package org.ohdsi.sql;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.File;
import java.io.IOException;
import java.io.InputStreamReader;
import java.io.Reader;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

import org.junit.jupiter.api.Test;

import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;

/**
 * Bindings add no translation behaviour: the Java API must give exactly what the core gives, which
 * {@code crates/sqlrender-core/tests/snapshots.rs} pins in {@code fixtures/snapshots/<dialect>.txt}.
 * Mirrors {@code bindings/r/tests/testthat/test-fixtures.R}.
 *
 * <p>The repository root is the system property {@code sqlrender.repo}, or {@code ../..} from the
 * working directory ({@code bindings/java} under Maven).
 */
class FixturesMatchCoreTest {
	/** All of translate.json's cases; the R test checks the same number. */
	static final int EXPECTED_CASES = 891;

	static File repoRoot() {
		String repo = System.getProperty("sqlrender.repo");
		File root = new File(repo == null || repo.isEmpty() ? "../.." : repo).getAbsoluteFile();
		assertTrue(new File(root, "fixtures/sqlrender/translate.json").isFile(),
				"no fixtures under " + root + " (set -Dsqlrender.repo)");
		return root;
	}

	/**
	 * The snapshot blocks of one dialect, by the id of the block's input:
	 * {@code "=== <id>[ temp_emulation_schema=<s>][ single_statement]\n<sql>\n---\n<output>\n"}.
	 */
	static Map<String, String> readSnapshot(File file) throws IOException {
		String text = new String(Files.readAllBytes(file.toPath()), StandardCharsets.UTF_8);
		Map<String, String> blocks = new HashMap<String, String>();
		for (String block : text.split("(?:^|\n)=== ", -1)) {
			if (block.isEmpty())
				continue;
			int newline = block.indexOf('\n');
			String header = newline < 0 ? block : block.substring(0, newline);
			int space = header.indexOf(' ');
			String id = space < 0 ? header : header.substring(0, space);
			blocks.put(id, newline < 0 ? "" : block.substring(newline + 1));
		}
		return blocks;
	}

	static String stringOrNull(JsonElement e) {
		return e == null || e.isJsonNull() ? null : e.getAsString();
	}

	@Test
	void fixturesMatchCore() throws IOException {
		File repo = repoRoot();
		JsonObject fixture;
		Reader reader = new InputStreamReader(
				Files.newInputStream(new File(repo, "fixtures/sqlrender/translate.json").toPath()),
				StandardCharsets.UTF_8);
		try {
			fixture = JsonParser.parseReader(reader).getAsJsonObject();
		} finally {
			reader.close();
		}
		String sessionId = fixture.get("session_id").getAsString();

		Map<String, Map<String, String>> snapshots = new HashMap<String, Map<String, String>>();
		Map<String, String> firstId = new HashMap<String, String>();
		List<String> failures = new ArrayList<String>();
		int cases = 0;
		int checked = 0;
		int errors = 0;
		int unknown = 0;
		for (JsonElement element : fixture.getAsJsonArray("cases")) {
			cases++;
			JsonObject c = element.getAsJsonObject();
			String id = c.get("id").getAsString();
			String sql = c.get("sql").getAsString();
			String dialect = c.get("dialect").getAsString();
			String schema = stringOrNull(c.get("temp_emulation_schema"));
			boolean single = c.get("single_statement").getAsBoolean();

			// snapshots.rs writes each distinct input once, under its first case's id.
			String key = sql + "\r" + schema + "\r" + single;
			if (!firstId.containsKey(key))
				firstId.put(key, id);

			File snapshotFile = new File(repo, "fixtures/snapshots/" + dialect.replace(' ', '_') + ".txt");
			if (!snapshotFile.isFile()) {
				// No snapshot: an unknown dialect, which is an error before any translation.
				assertThrows(RuntimeException.class, () -> SqlTranslate.translateSql(sql, dialect), id);
				unknown++;
				checked++;
				continue;
			}
			Map<String, String> snapshot = snapshots.get(dialect);
			if (snapshot == null) {
				snapshot = readSnapshot(snapshotFile);
				snapshots.put(dialect, snapshot);
			}
			String body = snapshot.get(firstId.get(key));
			String head = sql + "\n---\n";
			if (body == null || !body.startsWith(head)) {
				failures.add(id + ": snapshot input not found");
				continue;
			}
			String expected = body.substring(head.length());
			if (expected.endsWith("\n"))
				expected = expected.substring(0, expected.length() - 1);
			if (expected.startsWith("ERROR: "))
				errors++;

			String got;
			try {
				got = single ? SqlTranslate.translateSingleStatementSql(sql, dialect, sessionId, schema)
						: SqlTranslate.translateSql(sql, dialect, sessionId, schema);
			} catch (RuntimeException e) {
				assertEquals(RuntimeException.class, e.getClass(), id);
				got = "ERROR: " + e.getMessage();
			}
			if (!expected.equals(got))
				failures.add(id + ":\n  expected: " + expected + "\n  got:      " + got);
			checked++;
		}
		assertEquals(0, failures.size(), failures.size() + " mismatches:\n" + join(failures));
		assertEquals(EXPECTED_CASES, cases, "cases in translate.json");
		assertEquals(EXPECTED_CASES, checked, String.format(
				"cases checked (%d expected core errors, %d unknown dialects)", errors, unknown));
	}

	static String join(List<String> lines) {
		StringBuilder sb = new StringBuilder();
		for (int i = 0; i < lines.size() && i < 20; i++)
			sb.append(lines.get(i)).append('\n');
		return sb.toString();
	}
}
