package org.ohdsi.sql;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import org.junit.jupiter.api.Test;

/** The any-to-any API ({@link EngineTranslate}) end to end. */
class EngineTranslateTest {
	private static final String[] CDM = { "CDM\tPERSON\tPERSON_ID\tBIGINT", "CDM\tPERSON\tYEAR_OF_BIRTH\tINTEGER" };

	@Test
	void compatibleEqualsSqlTranslate() {
		String sql = "SELECT TOP 10 * FROM @schema.person; USE my_schema;";
		EngineTranslate.Result r = EngineTranslate.translate(sql, "sql server", "oracle", "compatible", null, null,
				null);
		assertEquals(SqlTranslate.translateSql(sql, "oracle"), r.sql());
		assertEquals(2, r.statements.size());
		assertTrue(r.terminated);
		assertEquals(0, r.binds.length);
		assertEquals(-1, r.columns);
		assertEquals("compatible", r.mode);
		assertTrue(r.admits.isEmpty());
	}

	@Test
	void modeIsCaseInsensitive() {
		assertEquals(SqlTranslate.translateSql("USE my_schema;", "oracle"),
				EngineTranslate.translate("USE my_schema;", "sql server", "oracle", "Compatible", null, null, null)
						.sql());
	}

	@Test
	void exactPostgreSqlToHanaWithCatalog() {
		EngineTranslate.Result r = EngineTranslate.translate("select person_id from person", "postgresql", "hana",
				"exact", CDM, null, null);
		assertTrue(r.sql().contains("\"CDM\".\"PERSON\""), r.sql());
		assertFalse(r.sql().contains("\"c1\""), r.sql());
		assertFalse(r.terminated);
		assertEquals(1, r.columns);
		assertEquals(0, r.binds.length);
	}

	@Test
	void exactDuckDbToHanaDeclines() {
		RuntimeException e = assertThrows(RuntimeException.class, () -> EngineTranslate
				.translate("select person_id from person", "duckdb", "hana", "exact", CDM, null, null));
		assertTrue(e.getMessage().contains("through the native view"), e.getMessage());
	}

	@Test
	void exactHanaToDuckDbWithCatalog() {
		EngineTranslate.Result r = EngineTranslate.translate(
				"SELECT \"PERSON_ID\" FROM \"CDM\".\"PERSON\" ORDER BY \"PERSON_ID\"", "hana", "duckdb", "exact",
				new String[] { "CDM\tPERSON\tPERSON_ID\tINTEGER" }, null, null);
		assertTrue(r.sql().contains("NULLS FIRST"), r.sql());
		assertFalse(r.terminated);
		assertEquals(1, r.columns);
		assertEquals(0, r.binds.length);
	}

	@Test
	void bindsAndColumnsAreParsed() {
		EngineTranslate.Result r = EngineTranslate.translate("select person_id from person where person_id = $1",
				"postgresql", "hana", "exact", CDM, new String[] { "int64" }, null);
		assertTrue(r.sql().contains("?") && !r.sql().contains("$1"), r.sql());
		assertArrayEquals(new int[] { 0 }, r.binds);
		assertEquals(1, r.columns);
		assertEquals("exact", r.mode);
		assertEquals(1, r.admits.size());
		assertTrue(r.admits.get(0).used);
		assertFalse(r.admits.get(0).ascii);
		assertEquals(-1, r.admits.get(0).maxTextUnits);
	}

	@Test
	void textParameterRulesAndModeAreParsed() {
		EngineTranslate.Result r = EngineTranslate.translate("select person_id from person where person_id = $1",
				"postgresql", "hana", "exact", CDM, new String[] { "int64", "text" }, null);
		assertEquals(2, r.admits.size());
		assertFalse(r.admits.get(1).used);
		assertEquals(5000, r.admits.get(1).maxTextUnits);
		EngineTranslate.Result p = EngineTranslate.translate("SELECT a FROM t", "hana", "duckdb", "exact", null,
				null, null);
		assertEquals("preserving", p.mode);
		assertTrue(p.admits.isEmpty());
	}

	@Test
	void unknownModeNamesTheValidModes() {
		IllegalArgumentException e = assertThrows(IllegalArgumentException.class,
				() -> EngineTranslate.translate("SELECT 1", "sql server", "oracle", "fuzzy", null, null, null));
		for (String mode : new String[] { "compatible", "preserving", "exact" })
			assertTrue(e.getMessage().contains(mode), e.getMessage());
	}

	@Test
	void coreErrorsAreRuntimeExceptions() {
		RuntimeException e = assertThrows(RuntimeException.class,
				() -> EngineTranslate.translate("SELECT 1", "sql server", "no_such_engine", "compatible", null, null,
						null));
		assertTrue(e.getMessage().contains("no_such_engine"), e.getMessage());
	}
}
