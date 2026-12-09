package org.ohdsi.sql;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTimeoutPreemptively;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assertions.fail;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.time.Duration;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

import org.junit.jupiter.api.Test;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;

/**
 * {@link StringUtils} against SqlRender 1.20.0's, recorded by {@code tools/record_spark_insert.java}
 * in {@code fixtures/sqlrender/spark_insert.json} ({@code tokenize} and {@code string_utils}).
 */
class StringUtilsTest {

	/**
	 * Accepted differences: SqlRender throws {@link StringIndexOutOfBoundsException} on SQL ending
	 * in {@code -} or {@code /} (it reads past the end looking for {@code --} or a block comment);
	 * here the character is a token like any other. The token texts we give instead.
	 */
	static final Map<String, List<String>> ACCEPTED = new HashMap<String, List<String>>();
	static {
		ACCEPTED.put("tokenize-18", Arrays.asList("a", "-"));
		ACCEPTED.put("tokenize-19", Arrays.asList("a", "/"));
	}

	static JsonObject fixture() throws IOException {
		File file = new File(FixturesMatchCoreTest.repoRoot(), "fixtures/sqlrender/spark_insert.json");
		String text = new String(Files.readAllBytes(file.toPath()), StandardCharsets.UTF_8);
		return JsonParser.parseString(text).getAsJsonObject();
	}

	static String str(JsonElement e) {
		return e == null || e.isJsonNull() ? null : e.getAsString();
	}

	static List<String> strings(JsonArray a) {
		List<String> out = new ArrayList<String>();
		for (JsonElement e : a)
			out.add(e.getAsString());
		return out;
	}

	@Test
	void tokenizeSqlMatchesSqlRender() throws IOException {
		JsonArray cases = fixture().getAsJsonArray("tokenize");
		assertTrue(cases.size() >= 15);
		for (JsonElement element : cases) {
			JsonObject c = element.getAsJsonObject();
			String id = c.get("id").getAsString();
			String sql = c.get("sql").getAsString();
			List<StringUtils.Token> tokens = StringUtils.tokenizeSql(sql);
			if (str(c.get("expected_error")) != null) {
				List<String> texts = new ArrayList<String>();
				for (StringUtils.Token t : tokens)
					texts.add(t.text);
				assertEquals(ACCEPTED.get(id), texts, id);
				continue;
			}
			assertFalse(ACCEPTED.containsKey(id), id + " is listed as accepted but SqlRender succeeds");
			JsonArray expected = c.getAsJsonArray("tokens");
			assertEquals(expected.size(), tokens.size(), id + ": token count");
			for (int i = 0; i < tokens.size(); i++) {
				JsonObject e = expected.get(i).getAsJsonObject();
				StringUtils.Token t = tokens.get(i);
				String where = id + " token " + i;
				assertEquals(e.get("text").getAsString(), t.text, where);
				assertEquals(e.get("start").getAsInt(), t.start, where);
				assertEquals(e.get("end").getAsInt(), t.end, where);
				assertEquals(e.get("in_quotes").getAsBoolean(), t.inQuotes, where);
				assertEquals(e.get("is_identifier").getAsBoolean(), t.isIdentifier(), where);
			}
		}
	}

	static Object call(String method, List<String> args) {
		switch (method) {
		case "replaceCharAt":
			return StringUtils.replaceCharAt(args.get(0), Integer.parseInt(args.get(1)), args.get(2).charAt(0));
		case "replace":
			return StringUtils.replace(args.get(0), Integer.parseInt(args.get(1)), Integer.parseInt(args.get(2)),
					args.get(3));
		case "replaceAll":
			return StringUtils.replaceAll(args.get(0), args.get(1), args.get(2));
		case "safeSplit":
			return StringUtils.safeSplit(args.get(0), args.get(1).charAt(0));
		case "join":
			return StringUtils.join(args.subList(0, args.size() - 1), args.get(args.size() - 1));
		case "splitAndKeep":
			return StringUtils.splitAndKeep(args.get(0), args.get(1));
		case "replaceWithConcat":
			return StringUtils.replaceWithConcat(args.get(0));
		default:
			throw new IllegalArgumentException("no such method in the fixture: " + method);
		}
	}

	@Test
	void helpersMatchSqlRender() throws IOException {
		JsonArray cases = fixture().getAsJsonArray("string_utils");
		assertTrue(cases.size() >= 20);
		for (JsonElement element : cases) {
			JsonObject c = element.getAsJsonObject();
			String id = c.get("id").getAsString();
			List<String> args = strings(c.getAsJsonArray("args"));
			String error = str(c.get("expected_error"));
			Object actual;
			try {
				actual = call(c.get("method").getAsString(), args);
			} catch (RuntimeException e) {
				assertEquals(error, e.getClass().getName(), id);
				continue;
			}
			if (error != null)
				fail(id + ": SqlRender throws " + error + ", we return " + actual);
			JsonElement expected = c.get("expected");
			if (expected.isJsonArray())
				assertEquals(strings(expected.getAsJsonArray()), actual, id);
			else
				assertEquals(expected.getAsString(), actual, id);
		}
	}

	@Test
	void tokenCopyKeepsEveryField() {
		StringUtils.Token t = StringUtils.tokenizeSql("'a'").get(1);
		assertTrue(t.inQuotes);
		StringUtils.Token copy = new StringUtils.Token(t);
		assertEquals(t.start, copy.start);
		assertEquals(t.end, copy.end);
		assertEquals(t.text, copy.text);
		assertTrue(copy.inQuotes);
		assertFalse(new StringUtils.Token().inQuotes);
	}

	@Test
	void replaceAllWithAnEmptySearchReturns() {
		// SqlRender loops forever.
		assertTimeoutPreemptively(Duration.ofSeconds(5),
				() -> assertEquals("abc", StringUtils.replaceAll("abc", "", "x")));
	}
}
