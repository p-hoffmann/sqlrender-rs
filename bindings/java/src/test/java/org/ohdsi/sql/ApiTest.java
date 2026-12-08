package org.ohdsi.sql;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import org.junit.jupiter.api.Test;

/** The supported API end to end. Expected values are SqlRender 1.20.0's unless said otherwise. */
class ApiTest {

	@Test
	void translateSql() {
		assertEquals("ALTER SESSION SET current_schema = my_schema;",
				SqlTranslate.translateSql("USE my_schema;", "oracle"));
	}

	@Test
	void translateSingleStatementSqlDropsTheSemicolon() {
		assertEquals("ALTER SESSION SET current_schema = my_schema",
				SqlTranslate.translateSingleStatementSql("USE my_schema;", "oracle"));
		RuntimeException e = assertThrows(RuntimeException.class,
				() -> SqlTranslate.translateSingleStatementSql("SELECT 1; SELECT 2;", "oracle"));
		assertTrue(e.getMessage().contains("SQL contains more than one statement"), e.getMessage());
	}

	@Test
	void tempTablesUseSessionIdAndSchema() {
		assertEquals("SELECT * FROM scratch.abcd1234t;",
				SqlTranslate.translateSql("SELECT * FROM #t;", "oracle", "abcd1234", "scratch"));
		assertEquals("SELECT * FROM scratch.abcd1234t",
				SqlTranslate.translateSingleStatementSql("SELECT * FROM #t;", "oracle", "abcd1234", "scratch"));
		// A null session id means the global one.
		String global = SqlTranslate.getGlobalSessionId();
		assertEquals("SELECT * FROM scratch." + global + "t;",
				SqlTranslate.translateSql("SELECT * FROM #t;", "oracle", null, "scratch"));
	}

	@Test
	void sessionIds() {
		String global = SqlTranslate.getGlobalSessionId();
		assertTrue(global.matches("[a-z][a-z0-9]{7}"), global);
		assertEquals(global, SqlTranslate.getGlobalSessionId());
		String id = SqlTranslate.generateSessionId();
		assertTrue(id.matches("[a-z][a-z0-9]{7}"), id);
		assertEquals(SqlTranslate.SESSION_ID_LENGTH, id.length());
		assertNotEquals(id, SqlTranslate.generateSessionId());
	}

	@Test
	void unknownDialectIsRuntimeExceptionWithCoreText() {
		RuntimeException e = assertThrows(RuntimeException.class,
				() -> SqlTranslate.translateSql("SELECT 1;", "no_such_dialect"));
		assertTrue(e.getMessage().contains("no_such_dialect"), e.getMessage());
	}

	@Test
	void translateCheckWarnsAboutLongTableNames() {
		String longName = "#" + repeat('a', 60);
		String[] warnings = SqlTranslate.check("CREATE TABLE " + longName + " (x INT);", "oracle");
		assertEquals(1, warnings.length);
		assertTrue(warnings[0].contains(longName), warnings[0]);
		assertArrayEquals(new String[0], SqlTranslate.check("SELECT 1;", "oracle"));
	}

	@Test
	void renderSql() {
		String s = "{DEFAULT @a = '123'} SELECT * FROM table WHERE x = @a AND {@b == 'blaat'}?{y = 1234}:{x = 1};";
		assertEquals("SELECT * FROM table WHERE x = abc AND x = 1;",
				SqlRender.renderSql(s, new String[] { "a" }, new String[] { "abc" }));
		assertEquals("SELECT * FROM table WHERE x = 123 AND y = 1234;",
				SqlRender.renderSql(s, new String[] { "b" }, new String[] { "blaat" }));
		// null arrays mean no parameters, as in SqlRender.
		assertEquals("SELECT * FROM table WHERE x = 123 AND x = 1;", SqlRender.renderSql(s, null, null));
	}

	@Test
	void renderSqlLengthMismatchIsAnError() {
		// Deliberate difference from SqlRender (see renderSql's Javadoc).
		RuntimeException e = assertThrows(RuntimeException.class,
				() -> SqlRender.renderSql("SELECT @a", new String[] { "a" }, new String[] { "1", "2" }));
		assertEquals("1 parameter names but 2 values", e.getMessage());
		assertThrows(RuntimeException.class,
				() -> SqlRender.renderSql("SELECT @a", new String[] { "a", "b" }, new String[] { "1" }));
	}

	@Test
	void renderCheck() {
		String[] warnings = SqlRender.check("SELECT @a", new String[] { "a", "b" }, new String[] { "1", "2" });
		assertEquals(1, warnings.length);
		assertTrue(warnings[0].contains("'b'"), warnings[0]);
		assertArrayEquals(new String[0], SqlRender.check("SELECT @a", null, null));
	}

	@Test
	void escapeDollarSign() {
		assertEquals("a\\$b\\$", SqlRender.escapeDollarSign("a$b$"));
		assertEquals("plain", SqlRender.escapeDollarSign("plain"));
	}

	@Test
	void splitSql() {
		assertArrayEquals(new String[] { "SELECT * INTO a FROM b", "USE x", "DROP TABLE c" },
				SqlSplit.splitSql("SELECT * INTO a FROM b; USE x; DROP TABLE c;"));
		assertArrayEquals(new String[] { "BEGIN\nSELECT * INTO a FROM b;\nEND;", "USE x" },
				SqlSplit.splitSql("BEGIN\nSELECT * INTO a FROM b;\nEND;\nUSE x;"));
	}

	static String repeat(char c, int n) {
		StringBuilder sb = new StringBuilder(n);
		for (int i = 0; i < n; i++)
			sb.append(c);
		return sb.toString();
	}
}
