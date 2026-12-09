// Usage: java -cp <SqlRender.jar> tools/record_spark_insert.java <out json>
//
// Records SqlRender's BigQuerySparkTranslate.sparkHandleInsert and StringUtils behaviour into
// fixtures/sqlrender/spark_insert.json. Run it with the jar of SqlRender 1.20.0 (in R:
// system.file("java", package = "SqlRender")); the jar is used only here, never by a build or
// a test.
//
// sparkHandleInsert runs against a fake JDBC Connection whose `show columns in <t>` returns
// the columns of `TABLES` (table name matched ignoring case and surrounding white space) and throws SQLException for any
// other table, as Spark does for a missing table. Each case also records the tables SqlRender
// asked for, in order.

import java.io.FileOutputStream;
import java.io.OutputStreamWriter;
import java.io.Writer;
import java.lang.reflect.InvocationHandler;
import java.lang.reflect.Method;
import java.lang.reflect.Proxy;
import java.nio.charset.StandardCharsets;
import java.sql.Connection;
import java.sql.ResultSet;
import java.sql.SQLException;
import java.sql.Statement;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

import org.ohdsi.sql.BigQuerySparkTranslate;
import org.ohdsi.sql.StringUtils;

public class RecordSparkInsert {

	/** Table name (lower case) to its columns, in table order, as `show columns` returns them. */
	static final Map<String, List<String>> TABLES = new LinkedHashMap<>();
	static {
		TABLES.put("cohort", Arrays.asList("cohort_definition_id", "subject_id", "cohort_start_date", "cohort_end_date"));
		TABLES.put("results.cohort_inclusion", Arrays.asList("cohort_definition_id", "rule_sequence", "name", "description"));
		// Metadata in mixed and upper case: SqlRender lower-cases it.
		TABLES.put("scratch.mixed", Arrays.asList("ID", "Value_Col", "Note"));
	}

	static final String[][] SPARK_INSERT = {
		{ "values-all-columns", "INSERT INTO cohort (cohort_definition_id, subject_id, cohort_start_date, cohort_end_date) VALUES (1, 2, CAST('2020-01-01' AS DATE), CAST('2020-12-31' AS DATE));" },
		{ "values-omitted-columns", "INSERT INTO cohort (subject_id, cohort_definition_id) VALUES (2, 1);" },
		{ "values-strings", "INSERT INTO results.cohort_inclusion (cohort_definition_id, rule_sequence, name) VALUES (1, 0, 'a, b');" },
		{ "values-no-semicolon", "INSERT INTO cohort (subject_id) VALUES (7)" },
		{ "values-lower-case-keywords", "insert into cohort (subject_id) values (7);" },
		{ "values-mixed-case-columns", "INSERT INTO cohort (SUBJECT_ID, Cohort_Definition_ID) VALUES (2, 1);" },
		{ "values-quoted-columns", "INSERT INTO cohort (`subject_id`, `cohort_definition_id`) VALUES (2, 1);" },
		{ "values-mixed-case-metadata", "INSERT INTO scratch.mixed (value_col, id) VALUES ('v', 1);" },
		{ "values-mixed-case-target", "INSERT INTO Scratch.Mixed (NOTE) VALUES ('n');" },
		{ "values-unknown-table", "INSERT INTO nosuch (a, b) VALUES (1, 2);" },
		{ "values-unknown-table-no-semicolon", "INSERT INTO nosuch (a, b) VALUES (1, 2)" },
		{ "values-column-not-in-table", "INSERT INTO cohort (subject_id, extra) VALUES (2, 3);" },
		{ "values-several-rows", "INSERT INTO cohort (subject_id, cohort_definition_id) VALUES (2, 1), (3, 1);" },
		{ "values-expression", "INSERT INTO cohort (cohort_start_date, subject_id) VALUES (date_add(CAST('2020-01-01' AS DATE), 1), 2 + 3);" },
		{ "select-all-columns", "INSERT INTO cohort (cohort_definition_id, subject_id, cohort_start_date, cohort_end_date) SELECT 1, person_id, start_date, end_date FROM events;" },
		{ "select-omitted-columns", "INSERT INTO cohort (subject_id, cohort_start_date) SELECT person_id, start_date FROM events WHERE person_id > 10;" },
		{ "select-aliases", "INSERT INTO results.cohort_inclusion (cohort_definition_id, rule_sequence, name)\nSELECT 1 as cohort_definition_id, 0 as rule_sequence, CAST('x' AS STRING) as name;" },
		{ "select-join-group", "INSERT INTO cohort (cohort_definition_id, subject_id, cohort_start_date)\nSELECT 3, e.person_id, MIN(e.start_date)\nFROM events e\nJOIN persons p ON e.person_id = p.person_id\nGROUP BY e.person_id;" },
		{ "select-mixed-case-columns", "INSERT INTO cohort (Subject_Id, COHORT_START_DATE) SELECT person_id, start_date FROM events;" },
		{ "select-quoted-columns", "INSERT INTO cohort (`subject_id`, cohort_start_date) SELECT person_id, start_date FROM events;" },
		{ "select-mixed-case-metadata", "INSERT INTO scratch.mixed (Note, ID) SELECT n, i FROM src;" },
		{ "select-unknown-table", "INSERT INTO nosuch (a) SELECT 1;" },
		{ "select-cte-after-insert", "INSERT INTO cohort (subject_id, cohort_definition_id) WITH x AS (SELECT person_id FROM events) SELECT person_id, 1 FROM x;" },
		{ "select-cte-before-insert", "WITH x AS (SELECT person_id FROM events) INSERT INTO cohort (subject_id, cohort_definition_id) SELECT person_id, 1 FROM x;" },
		{ "select-union", "INSERT INTO cohort (subject_id) SELECT a FROM t1 UNION ALL SELECT b FROM t2;" },
		{ "select-tabs-newlines", "INSERT INTO cohort\t(subject_id,\n\tcohort_end_date)\nSELECT\tperson_id,\n\t\tend_date\nFROM  events;" },
		{ "select-comment", "-- fill the cohort\nINSERT INTO cohort (subject_id) /* ids */ SELECT person_id FROM events;" },
		{ "no-column-list", "INSERT INTO cohort SELECT * FROM other;" },
		{ "insert-overwrite", "INSERT OVERWRITE TABLE cohort SELECT * FROM other;" },
		{ "not-an-insert", "SELECT a,  'x  y' FROM t;" },
		{ "multi-statement", "DELETE FROM cohort WHERE cohort_definition_id = 1;\nINSERT INTO cohort (subject_id, cohort_definition_id) SELECT person_id, 1 FROM events;\nINSERT INTO results.cohort_inclusion (name, rule_sequence) VALUES ('r', 0);\nSELECT COUNT(*) FROM cohort;" },
		{ "multi-statement-no-final-semicolon", "INSERT INTO cohort (subject_id) VALUES (1);\nSELECT 1" },
		{ "multi-statement-unknown-table", "INSERT INTO nosuch (a) VALUES (1);\nINSERT INTO cohort (subject_id) VALUES (1);" },
		{ "string-with-semicolon", "INSERT INTO results.cohort_inclusion (name, description) VALUES ('a;b', 'c');" },
		{ "empty", "" },
	};

	static final List<String> LOOKUPS = new ArrayList<>();

	static Connection fakeConnection() {
		InvocationHandler connection = (proxy, method, args) -> {
			if (method.getName().equals("createStatement"))
				return Proxy.newProxyInstance(Statement.class.getClassLoader(), new Class<?>[] { Statement.class },
						(p, m, a) -> {
							if (m.getName().equals("executeQuery"))
								return showColumns((String) a[0]);
							if (m.getName().equals("close"))
								return null;
							throw new UnsupportedOperationException(m.getName());
						});
			if (method.getName().equals("close"))
				return null;
			throw new UnsupportedOperationException(method.getName());
		};
		return (Connection) Proxy.newProxyInstance(Connection.class.getClassLoader(), new Class<?>[] { Connection.class },
				connection);
	}

	static ResultSet showColumns(String query) throws SQLException {
		String prefix = "show columns in ";
		if (!query.startsWith(prefix))
			throw new SQLException("unexpected query: " + query);
		String table = query.substring(prefix.length());
		LOOKUPS.add(table);
		// Spark ignores the white space SqlRender leaves around the name.
		List<String> columns = TABLES.get(table.trim().toLowerCase());
		if (columns == null)
			throw new SQLException("Table or view not found: " + table);
		int[] row = { -1 };
		return (ResultSet) Proxy.newProxyInstance(ResultSet.class.getClassLoader(), new Class<?>[] { ResultSet.class },
				(p, m, a) -> {
					switch (m.getName()) {
					case "next":
						return ++row[0] < columns.size();
					case "getString":
						if (!"COL_NAME".equalsIgnoreCase((String) a[0]))
							throw new SQLException("no column " + a[0]);
						return columns.get(row[0]);
					case "close":
						return null;
					default:
						throw new UnsupportedOperationException(m.getName());
					}
				});
	}

	// JSON ---------------------------------------------------------------------------------

	static String str(String s) {
		if (s == null)
			return "null";
		StringBuilder b = new StringBuilder("\"");
		for (char c : s.toCharArray()) {
			switch (c) {
			case '"': b.append("\\\""); break;
			case '\\': b.append("\\\\"); break;
			case '\n': b.append("\\n"); break;
			case '\r': b.append("\\r"); break;
			case '\t': b.append("\\t"); break;
			default:
				if (c < 0x20 || c > 0x7e)
					b.append(String.format("\\u%04x", (int) c));
				else
					b.append(c);
			}
		}
		return b.append('"').toString();
	}

	static String strs(List<String> list) {
		List<String> quoted = new ArrayList<>();
		for (String s : list)
			quoted.add(str(s));
		return "[" + String.join(", ", quoted) + "]";
	}

	static String error(Throwable t) {
		return str(t.getClass().getName());
	}

	// StringUtils cases ----------------------------------------------------------------------

	static final String[] TOKENIZE = {
		"SELECT a.b, c FROM t WHERE x = 1;",
		"SELECT 'it''s', \"a b\", 'x\"y', \"p'q\" FROM t",
		"SELECT [col name], `bt` FROM [dbo].[t]",
		"SELECT a -- comment\nFROM t /* block\ncomment */ WHERE b = 2",
		"SELECT a --hint distribute_on_key(a)\nFROM t",
		"SELECT 1 --hin",
		"x --hint",
		"SELECT @a, @@b, {@c}?{1}:{2}, @d.@e FROM @schema.t",
		"SELECT '--not a comment', '/* nor this */' FROM t",
		"SELECT\tcafé_1, x\r\nFROM t",
		"a<>b>=c!=d||e::f",
		"SELECT 1 /* unterminated",
		"SELECT 1 -- unterminated",
		"*/ a",
		"",
		"   ",
		"x_1 2y",
		"a-",
		"a/",
	};

	interface Call {
		Object run() throws Exception;
	}

	static final List<String> CASES = new ArrayList<>();

	static void utilsCase(String id, String method, List<String> args, Call call) {
		String expected = "null";
		String err = "null";
		try {
			Object v = call.run();
			if (v instanceof List) {
				List<String> list = new ArrayList<>();
				for (Object o : (List<?>) v)
					list.add((String) o);
				expected = strs(list);
			} else {
				expected = str((String) v);
			}
		} catch (Throwable t) {
			err = error(t);
		}
		CASES.add("    {\"id\": " + str(id) + ", \"method\": " + str(method) + ", \"args\": " + strs(args)
				+ ", \"expected\": " + expected + ", \"expected_error\": " + err + "}");
	}

	static List<String> l(String... s) {
		return Arrays.asList(s);
	}

	public static void main(String[] argv) throws Exception {
		if (argv.length != 1)
			throw new IllegalArgumentException("usage: record_spark_insert.java <out json>");

		List<String> insertCases = new ArrayList<>();
		for (String[] c : SPARK_INSERT) {
			LOOKUPS.clear();
			String expected = "null";
			String err = "null";
			try {
				expected = str(BigQuerySparkTranslate.sparkHandleInsert(c[1], fakeConnection()));
			} catch (Throwable t) {
				err = error(t);
			}
			insertCases.add("    {\"id\": " + str(c[0]) + ", \"sql\": " + str(c[1]) + ", \"lookups\": "
					+ strs(new ArrayList<>(LOOKUPS)) + ", \"expected\": " + expected + ", \"expected_error\": " + err
					+ "}");
		}

		List<String> tokenizeCases = new ArrayList<>();
		for (int i = 0; i < TOKENIZE.length; i++) {
			String sql = TOKENIZE[i];
			String tokens = "null";
			String err = "null";
			try {
				List<String> list = new ArrayList<>();
				for (StringUtils.Token t : StringUtils.tokenizeSql(sql))
					list.add("{\"start\": " + t.start + ", \"end\": " + t.end + ", \"text\": " + str(t.text)
							+ ", \"in_quotes\": " + t.inQuotes + ", \"is_identifier\": " + t.isIdentifier() + "}");
				tokens = "[" + String.join(", ", list) + "]";
			} catch (Throwable t) {
				err = error(t);
			}
			tokenizeCases.add("    {\"id\": \"tokenize-" + (i + 1) + "\", \"sql\": " + str(sql) + ", \"tokens\": " + tokens
					+ ", \"expected_error\": " + err + "}");
		}

		utilsCase("replaceCharAt-1", "replaceCharAt", l("abc", "1", "x"), () -> StringUtils.replaceCharAt("abc", 1, 'x'));
		utilsCase("replaceCharAt-2", "replaceCharAt", l("abc", "3", "x"), () -> StringUtils.replaceCharAt("abc", 3, 'x'));
		utilsCase("replace-1", "replace", l("abcdef", "1", "3", "XY"), () -> StringUtils.replace("abcdef", 1, 3, "XY"));
		utilsCase("replace-2", "replace", l("abcdef", "4", "10", "Z"), () -> StringUtils.replace("abcdef", 4, 10, "Z"));
		utilsCase("replace-3", "replace", l("abcdef", "6", "6", "Z"), () -> StringUtils.replace("abcdef", 6, 6, "Z"));
		utilsCase("replace-4", "replace", l("abc", "5", "6", "Z"), () -> StringUtils.replace("abc", 5, 6, "Z"));
		utilsCase("replaceAll-1", "replaceAll", l("a.b.c", ".", "::"), () -> StringUtils.replaceAll("a.b.c", ".", "::"));
		utilsCase("replaceAll-2", "replaceAll", l("aaaa", "aa", "a"), () -> StringUtils.replaceAll("aaaa", "aa", "a"));
		utilsCase("replaceAll-3", "replaceAll", l("abab", "b", "bb"), () -> StringUtils.replaceAll("abab", "b", "bb"));
		utilsCase("replaceAll-4", "replaceAll", l("abc", "x", "y"), () -> StringUtils.replaceAll("abc", "x", "y"));
		utilsCase("safeSplit-1", "safeSplit", l("a,b,\"c,d\",e", ","), () -> StringUtils.safeSplit("a,b,\"c,d\",e", ','));
		utilsCase("safeSplit-2", "safeSplit", l("a\\,b,c\\\\,d", ","), () -> StringUtils.safeSplit("a\\,b,c\\\\,d", ','));
		utilsCase("safeSplit-3", "safeSplit", l("", ","), () -> StringUtils.safeSplit("", ','));
		utilsCase("safeSplit-4", "safeSplit", l(",a,,", ","), () -> StringUtils.safeSplit(",a,,", ','));
		utilsCase("safeSplit-5", "safeSplit", l("a\\\"b,c\"d;e\";f", ";"), () -> StringUtils.safeSplit("a\\\"b,c\"d;e\";f", ';'));
		utilsCase("join-1", "join", l("a", "b", "c", ", "), () -> StringUtils.join(l("a", "b", "c"), ", "));
		utilsCase("join-2", "join", l(", "), () -> StringUtils.join(new ArrayList<String>(), ", "));
		utilsCase("join-3", "join", l("x", "-"), () -> StringUtils.join(l("x"), "-"));
		utilsCase("splitAndKeep-1", "splitAndKeep", l("a1b22c", "\\d+"), () -> StringUtils.splitAndKeep("a1b22c", "\\d+"));
		utilsCase("splitAndKeep-2", "splitAndKeep", l("1a2", "\\d"), () -> StringUtils.splitAndKeep("1a2", "\\d"));
		utilsCase("splitAndKeep-3", "splitAndKeep", l("abc", "x"), () -> StringUtils.splitAndKeep("abc", "x"));
		utilsCase("splitAndKeep-4", "splitAndKeep", l("", "x"), () -> StringUtils.splitAndKeep("", "x"));
		String[] concat = {
			"SELECT 'it''s' FROM t",
			"SELECT 'a', '''', 'b''c''d' FROM t",
			"SELECT 'no escapes', \"col\" FROM t",
			"SELECT 'x''\"/\\y' FROM t",
			"SELECT \"a\"\"b\" FROM t",
			"SELECT '''lead', 'trail''' FROM t",
			"",
		};
		for (int i = 0; i < concat.length; i++) {
			String v = concat[i];
			utilsCase("replaceWithConcat-" + (i + 1), "replaceWithConcat", l(v), () -> StringUtils.replaceWithConcat(v));
		}

		try (Writer w = new OutputStreamWriter(new FileOutputStream(argv[0]), StandardCharsets.UTF_8)) {
			w.write("{\n");
			w.write("  \"source\": \"SqlRender 1.20.0 (SqlRender.jar of the R package), tools/record_spark_insert.java\",\n");
			w.write("  \"tables\": {\n");
			List<String> tables = new ArrayList<>();
			for (Map.Entry<String, List<String>> e : TABLES.entrySet())
				tables.add("    " + str(e.getKey()) + ": " + strs(e.getValue()));
			w.write(String.join(",\n", tables) + "\n  },\n");
			w.write("  \"spark_insert\": [\n" + String.join(",\n", insertCases) + "\n  ],\n");
			w.write("  \"tokenize\": [\n" + String.join(",\n", tokenizeCases) + "\n  ],\n");
			w.write("  \"string_utils\": [\n" + String.join(",\n", CASES) + "\n  ]\n");
			w.write("}\n");
		}
	}
}
