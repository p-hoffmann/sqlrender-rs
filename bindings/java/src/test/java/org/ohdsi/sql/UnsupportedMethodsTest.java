package org.ohdsi.sql;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertThrows;

import org.junit.jupiter.api.function.Executable;
import org.junit.jupiter.api.Test;

/** SqlRender methods that rely on its replacement-pattern engine throw, saying why. */
class UnsupportedMethodsTest {

	static void assertUnsupported(Executable call) {
		UnsupportedOperationException e = assertThrows(UnsupportedOperationException.class, call);
		assertNotNull(e.getMessage());
		assertFalse(e.getMessage().trim().isEmpty());
	}

	@Test
	void replacementPatternMethodsThrow() {
		assertUnsupported(() -> SqlTranslate.setReplacementPatterns("/tmp/replacementPatterns.csv"));
		assertUnsupported(() -> SqlTranslate.setReplacementPatterns(null));
		assertUnsupported(
				() -> SqlTranslate.translateSqlWithPath("SELECT 1;", "postgresql", null, null, "/tmp/p.csv"));
		assertUnsupported(() -> SqlTranslate.translateSqlWithPath("SELECT 1;", "postgresql", null, null, null));
		assertUnsupported(() -> SqlTranslate.translateSingleStatementSqlWithPath("SELECT 1;", "postgresql", null,
				null, "/tmp/p.csv"));
		assertUnsupported(() -> SqlTranslate.translateSingleStatementSqlWithPath("SELECT 1;", "postgresql", null,
				null, null));
	}

	@Test
	@SuppressWarnings("deprecation")
	void sqlServerSourceDialectIsAccepted() {
		String sql = "SELECT TOP 10 * FROM #t;";
		assertEquals(SqlTranslate.translateSql(sql, "postgresql"),
				SqlTranslate.translateSql(sql, "sql server", "postgresql"));
		assertEquals(SqlTranslate.translateSql(sql, "oracle", "abcd1234", "scratch"),
				SqlTranslate.translateSql(sql, "sql server", "oracle", "abcd1234", "scratch"));
		// SqlRender's R API has always spelled it "sql server"; case is ignored.
		assertEquals(SqlTranslate.translateSql(sql, "postgresql"),
				SqlTranslate.translateSql(sql, "SQL Server", "postgresql"));
		// SqlRender ignores the argument, so null means the default, SQL Server.
		assertEquals(SqlTranslate.translateSql(sql, "postgresql"), SqlTranslate.translateSql(sql, null, "postgresql"));
		assertEquals(SqlTranslate.translateSql(sql, "oracle", "abcd1234", "scratch"),
				SqlTranslate.translateSql(sql, null, "oracle", "abcd1234", "scratch"));
	}

	@Test
	@SuppressWarnings("deprecation")
	void otherSourceDialectsThrow() {
		assertUnsupported(() -> SqlTranslate.translateSql("SELECT 1;", "postgresql", "oracle"));
		assertUnsupported(() -> SqlTranslate.translateSql("SELECT 1;", "sqlserver", "oracle"));
		assertUnsupported(() -> SqlTranslate.translateSql("SELECT 1;", "", "oracle"));
		assertUnsupported(() -> SqlTranslate.translateSql("SELECT 1;", "oracle", "postgresql", null, null));
	}
}
