package org.ohdsi.sql;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.File;
import java.io.IOException;
import java.lang.reflect.Proxy;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.sql.Connection;
import java.sql.Driver;
import java.sql.DriverManager;
import java.sql.DriverPropertyInfo;
import java.sql.ResultSet;
import java.sql.SQLException;
import java.sql.SQLFeatureNotSupportedException;
import java.sql.Statement;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Properties;
import java.util.logging.Logger;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

import org.junit.jupiter.api.Test;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;

/**
 * {@link BigQuerySparkTranslate#sparkHandleInsert} against SqlRender 1.20.0's, recorded by
 * {@code tools/record_spark_insert.java} in {@code fixtures/sqlrender/spark_insert.json} with the
 * same fake connection as here: {@code show columns in <t>} returns the fixture's columns for
 * {@code t} (ignoring case and surrounding white space) and throws {@link SQLException} for any
 * other table. Outputs are compared as {@code crates/sqlrender-core/tests/golden_spark_insert.rs}
 * compares them: ignoring case and white space, or exactly against {@code ours}
 * for the accepted differences in {@code fixtures/sqlrender/known_failures.toml}.
 */
class BigQuerySparkTranslateTest {

	/** A fake Spark connection; records the tables queried and the objects closed. */
	static class FakeSpark {
		final Map<String, List<String>> tables = new HashMap<String, List<String>>();
		final List<String> queried = new ArrayList<String>();
		int open;
		boolean failCreateStatement;
		boolean closed;

		FakeSpark table(String name, String... columns) {
			tables.put(name.toLowerCase(), Arrays.asList(columns));
			return this;
		}

		Connection connection() {
			return (Connection) Proxy.newProxyInstance(getClass().getClassLoader(), new Class<?>[] { Connection.class },
					(proxy, method, args) -> {
						switch (method.getName()) {
						case "createStatement":
							if (failCreateStatement)
								throw new SQLException("not a Spark server");
							open++;
							return statement();
						case "close":
							closed = true;
							return null;
						default:
							throw new UnsupportedOperationException(method.getName());
						}
					});
		}

		Statement statement() {
			return (Statement) Proxy.newProxyInstance(getClass().getClassLoader(), new Class<?>[] { Statement.class },
					(proxy, method, args) -> {
						switch (method.getName()) {
						case "executeQuery":
							return resultSet((String) args[0]);
						case "close":
							open--;
							return null;
						default:
							throw new UnsupportedOperationException(method.getName());
						}
					});
		}

		ResultSet resultSet(String query) throws SQLException {
			String prefix = "show columns in ";
			assertTrue(query.startsWith(prefix), query);
			String table = query.substring(prefix.length());
			queried.add(table);
			final List<String> columns = tables.get(table.trim().toLowerCase());
			if (columns == null)
				throw new SQLException("Table or view not found: " + table);
			open++;
			final int[] row = { -1 };
			return (ResultSet) Proxy.newProxyInstance(getClass().getClassLoader(), new Class<?>[] { ResultSet.class },
					(proxy, method, args) -> {
						switch (method.getName()) {
						case "next":
							return ++row[0] < columns.size();
						case "getString":
							if (!"COL_NAME".equals(args[0]))
								throw new SQLException("no column " + args[0]);
							return columns.get(row[0]);
						case "close":
							open--;
							return null;
						default:
							throw new UnsupportedOperationException(method.getName());
						}
					});
		}
	}

	/** SqlRender's R {@code expect_equal_ignore_spaces} (see {@code tests/common/mod.rs}). */
	static String ignoreSpaces(String s) {
		StringBuilder spaced = new StringBuilder();
		for (char c : s.toCharArray()) {
			if (c == ';' || c == '(' || c == ')' || c == '\'' || (c >= '+' && c <= '/') || c == '|' || c == '*'
					|| c == '\n')
				spaced.append(' ').append(c).append(' ');
			else
				spaced.append(c);
		}
		return spaced.toString().replaceAll(" +", " ");
	}

	/** Equal ignoring case and white space (every white space character read as a space). */
	static boolean sameIgnoringCaseAndSpaces(String a, String b) {
		return ignoreSpaces(a.replaceAll("\\s", " ").toLowerCase())
				.equals(ignoreSpaces(b.replaceAll("\\s", " ").toLowerCase()));
	}

	/** A TOML basic string's value. */
	static String unescape(String s) {
		StringBuilder b = new StringBuilder();
		for (int i = 0; i < s.length(); i++) {
			char c = s.charAt(i);
			if (c != '\\') {
				b.append(c);
				continue;
			}
			char e = s.charAt(++i);
			switch (e) {
			case 'n': b.append('\n'); break;
			case 'r': b.append('\r'); break;
			case 't': b.append('\t'); break;
			case '"': b.append('"'); break;
			case '\\': b.append('\\'); break;
			default: throw new IllegalArgumentException("escape \\" + e + " in known_failures.toml");
			}
		}
		return b.toString();
	}

	/**
	 * The {@code ours} of each {@code [spark_insert]} entry of {@code known_failures.toml}. Entries
	 * there are one line each: {@code "id" = { reason = "...", ours = "..." }}.
	 */
	static Map<String, String> acceptedDifferences() throws IOException {
		File file = new File(FixturesMatchCoreTest.repoRoot(), "fixtures/sqlrender/known_failures.toml");
		Map<String, String> ours = new HashMap<String, String>();
		Pattern entry = Pattern.compile(
				"^\"([^\"]+)\" = \\{ reason = \"((?:[^\"\\\\]|\\\\.)*)\", ours = \"((?:[^\"\\\\]|\\\\.)*)\" \\}$");
		boolean inSection = false;
		for (String line : Files.readAllLines(file.toPath(), StandardCharsets.UTF_8)) {
			if (line.startsWith("[")) {
				inSection = line.equals("[spark_insert]");
				continue;
			}
			if (!inSection || line.trim().isEmpty() || line.startsWith("#"))
				continue;
			Matcher m = entry.matcher(line);
			assertTrue(m.matches(), "unexpected [spark_insert] line: " + line);
			ours.put(m.group(1), unescape(m.group(3)));
		}
		return ours;
	}

	static FakeSpark fixtureSpark(JsonObject fixture) {
		FakeSpark spark = new FakeSpark();
		for (Map.Entry<String, JsonElement> t : fixture.getAsJsonObject("tables").entrySet()) {
			List<String> columns = StringUtilsTest.strings(t.getValue().getAsJsonArray());
			spark.table(t.getKey(), columns.toArray(new String[0]));
		}
		return spark;
	}

	@Test
	void sparkHandleInsertMatchesSqlRender() throws Exception {
		JsonObject fixture = StringUtilsTest.fixture();
		Map<String, String> accepted = acceptedDifferences();
		JsonArray cases = fixture.getAsJsonArray("spark_insert");
		assertTrue(cases.size() >= 30);
		List<String> failures = new ArrayList<String>();
		for (JsonElement element : cases) {
			JsonObject c = element.getAsJsonObject();
			String id = c.get("id").getAsString();
			String sql = c.get("sql").getAsString();
			String expected = c.get("expected").getAsString();
			FakeSpark spark = fixtureSpark(fixture);
			String ours = BigQuerySparkTranslate.sparkHandleInsert(sql, spark.connection());
			assertEquals(0, spark.open, id + ": statements and result sets closed");
			assertFalse(spark.closed, id + ": the caller's connection stays open");
			// Each target once, as SqlRender writes it (SqlRender asks again for a repeated table).
			List<String> lookups = new ArrayList<String>();
			for (String t : StringUtilsTest.strings(c.getAsJsonArray("lookups")))
				if (!lookups.contains(t.trim()))
					lookups.add(t.trim());
			assertEquals(lookups, spark.queried, id + ": tables looked up");
			boolean ok = accepted.containsKey(id) ? ours.equals(accepted.get(id))
					: sameIgnoringCaseAndSpaces(ours, expected);
			if (!ok)
				failures.add(id + ":\n  sqlrender: " + expected.replace("\r", "\\r").replace("\n", "\\n")
						+ "\n  ours:      " + ours.replace("\n", "\\n"));
		}
		assertTrue(failures.isEmpty(), String.join("\n", failures));
	}

	@Test
	void aFailedLookupLeavesTheStatementUnchanged() throws SQLException {
		// No such table.
		String sql = "INSERT INTO nosuch (a, b) VALUES (1, 2);";
		FakeSpark spark = new FakeSpark();
		assertEquals(sql, BigQuerySparkTranslate.sparkHandleInsert(sql, spark.connection()));
		assertEquals(Arrays.asList("nosuch"), spark.queried);
		// Not a Spark server.
		FakeSpark notSpark = new FakeSpark().table("t", "a", "b");
		notSpark.failCreateStatement = true;
		String two = "INSERT INTO t (b) SELECT 1;\nINSERT INTO t (a) VALUES (1);";
		assertEquals(two, BigQuerySparkTranslate.sparkHandleInsert(two, notSpark.connection()));
		assertEquals(0, notSpark.open);
	}

	@Test
	void columnsAreMatchedIgnoringCaseAndQuotes() throws SQLException {
		FakeSpark spark = new FakeSpark().table("s.t", "ID", "Value_Col", "note");
		String sql = "INSERT INTO s.t (`value_col`, Id) VALUES ('v', 1);\n"
				+ "INSERT INTO s.t (NOTE) SELECT n FROM src;\n"
				+ "SELECT 1;";
		String out = BigQuerySparkTranslate.sparkHandleInsert(sql, spark.connection());
		String expected = "INSERT INTO s.t VALUES (1, 'v', NULL);\n"
				+ "WITH cte_wrapper (NOTE) AS (SELECT n FROM src) "
				+ "INSERT INTO s.t SELECT NULL AS id, NULL AS value_col, NOTE FROM cte_wrapper;\n"
				+ "SELECT 1;";
		assertTrue(sameIgnoringCaseAndSpaces(expected, out), out);
		assertEquals(Arrays.asList("s.t"), spark.queried);
	}

	@Test
	void nullSqlThrows() {
		assertThrows(RuntimeException.class,
				() -> BigQuerySparkTranslate.sparkHandleInsert(null, new FakeSpark().connection()));
	}

	/** A JDBC driver for {@code jdbc:fake-spark:}, handing out one {@link FakeSpark} connection. */
	static class FakeDriver implements Driver {
		final FakeSpark spark;

		FakeDriver(FakeSpark spark) {
			this.spark = spark;
		}

		public Connection connect(String url, Properties info) {
			return acceptsURL(url) ? spark.connection() : null;
		}

		public boolean acceptsURL(String url) {
			return url.startsWith("jdbc:fake-spark:");
		}

		public DriverPropertyInfo[] getPropertyInfo(String url, Properties info) {
			return new DriverPropertyInfo[0];
		}

		public int getMajorVersion() {
			return 1;
		}

		public int getMinorVersion() {
			return 0;
		}

		public boolean jdbcCompliant() {
			return false;
		}

		public Logger getParentLogger() throws SQLFeatureNotSupportedException {
			throw new SQLFeatureNotSupportedException();
		}
	}

	@Test
	void connectionStringOverloadClosesItsConnection() throws SQLException {
		FakeSpark spark = new FakeSpark().table("t", "a", "b");
		FakeDriver driver = new FakeDriver(spark);
		DriverManager.registerDriver(driver);
		try {
			String sql = "INSERT INTO t (b) VALUES (2)";
			assertEquals(BigQuerySparkTranslate.sparkHandleInsert(sql, new FakeSpark().table("t", "a", "b").connection()),
					BigQuerySparkTranslate.sparkHandleInsert(sql, "jdbc:fake-spark:x"));
			assertTrue(spark.closed);
			assertEquals(0, spark.open);
		} finally {
			DriverManager.deregisterDriver(driver);
		}
		assertThrows(SQLException.class, () -> BigQuerySparkTranslate.sparkHandleInsert("SELECT 1", "jdbc:none:x"));
	}

	@Test
	void translateStepsAreUnsupported() {
		UnsupportedMethodsTest.assertUnsupported(() -> BigQuerySparkTranslate.translatebigQuery("SELECT 1"));
		UnsupportedMethodsTest.assertUnsupported(() -> BigQuerySparkTranslate.translateSpark("SELECT 1"));
	}

	/** Several threads at once, each with its own connection. */
	@Test
	void concurrentCalls() throws Exception {
		final String sql = "INSERT INTO t (b) SELECT x FROM s;";
		final String expected = BigQuerySparkTranslate.sparkHandleInsert(sql,
				new FakeSpark().table("t", "a", "b").connection());
		final Map<Integer, String> results = new LinkedHashMap<Integer, String>();
		List<Thread> threads = new ArrayList<Thread>();
		for (int i = 0; i < 8; i++) {
			final int n = i;
			Thread t = new Thread(() -> {
				String out = null;
				try {
					for (int k = 0; k < 50; k++)
						out = BigQuerySparkTranslate.sparkHandleInsert(sql,
								new FakeSpark().table("t", "a", "b").connection());
				} catch (SQLException e) {
					out = e.toString();
				}
				synchronized (results) {
					results.put(n, out);
				}
			});
			threads.add(t);
			t.start();
		}
		for (Thread t : threads)
			t.join();
		for (String out : results.values())
			assertEquals(expected, out);
		assertEquals(8, results.size());
	}
}
