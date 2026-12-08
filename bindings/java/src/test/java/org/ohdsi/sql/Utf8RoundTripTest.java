package org.ohdsi.sql;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import org.junit.jupiter.api.Test;

/**
 * Java strings cross JNI as modified UTF-8 (supplementary characters as surrogate pairs, U+0000 as
 * two bytes). They must arrive in the core as proper UTF-8 and come back unchanged.
 */
class Utf8RoundTripTest {
	// U+1F600 is a supplementary character: a surrogate pair in Java.
	static final String TEXT = "café 中文 😀";

	@Test
	void translateKeepsNonAscii() {
		String sql = "SELECT '" + TEXT + "' AS x FROM t WHERE y = 'ü';";
		for (String dialect : new String[] { "postgresql", "oracle", "sql server" }) {
			String out = SqlTranslate.translateSql(sql, dialect);
			assertTrue(out.contains(TEXT), dialect + ": " + out);
			assertTrue(out.contains("'ü'"), dialect + ": " + out);
		}
		assertEquals("SELECT '" + TEXT + "' AS x", SqlTranslate.translateSql("SELECT '" + TEXT + "' AS x", "postgresql"));
	}

	@Test
	void renderKeepsNonAscii() {
		assertEquals("SELECT '" + TEXT + "' AS été",
				SqlRender.renderSql("SELECT '@v' AS @é", new String[] { "v", "é" }, new String[] { TEXT, "été" }));
		assertEquals("SELECT 'a\u0000b'", SqlRender.renderSql("SELECT '@v'", new String[] { "v" },
				new String[] { "a\u0000b" }));
	}

	@Test
	void splitKeepsNonAscii() {
		assertArrayEquals(new String[] { "SELECT '" + TEXT + "'", "SELECT '😀'" },
				SqlSplit.splitSql("SELECT '" + TEXT + "'; SELECT '😀';"));
	}

	@Test
	void errorMessagesKeepNonAscii() {
		try {
			SqlTranslate.translateSql("SELECT 1;", "dialect_é😀");
		} catch (RuntimeException e) {
			assertTrue(e.getMessage().contains("dialect_é😀"), e.getMessage());
			return;
		}
		throw new AssertionError("no exception");
	}
}
