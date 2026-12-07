package org.ohdsi.sql;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.util.concurrent.atomic.AtomicReference;

import org.junit.jupiter.api.Test;

/**
 * The deepest SQL the core's complexity guard accepts translates on any Java thread, for every
 * target: the same result on the calling thread and on a 256 KB thread as on a 512 MB one, never a
 * crashed JVM. Mirrors {@code crates/sqlrender-core/tests/deep_nesting.rs}.
 */
class DeepNestingTest {
	/** The deepest {@code CASE} nesting the guard accepts. */
	static final int MAX_CASE = 510;
	/** The deepest parenthesis nesting the guard accepts. */
	static final int MAX_PARENS = 511;

	static final String[] DIALECTS = { "sql server", "oracle", "postgresql", "pdw", "impala", "netezza",
			"bigquery", "spark", "sqlite", "redshift", "hive", "sqlite extended", "duckdb", "snowflake", "synapse",
			"iris", "trexdb" };

	static String nestedCase(int depth) {
		String s = "1";
		for (int i = 0; i < depth; i++)
			s = "CASE WHEN a = 1 THEN " + s + " ELSE 0 END";
		return "SELECT " + s + " FROM t;";
	}

	static String nestedParens(int depth) {
		StringBuilder sb = new StringBuilder("SELECT ");
		for (int i = 0; i < depth; i++)
			sb.append('(');
		sb.append('1');
		for (int i = 0; i < depth; i++)
			sb.append(')');
		return sb.append(" FROM t;").toString();
	}

	/** The translation, or the exception's message prefixed with its class. */
	static String translate(String sql, String dialect) {
		try {
			return SqlTranslate.translateSql(sql, dialect);
		} catch (RuntimeException e) {
			return e.getClass().getName() + ": " + e.getMessage();
		}
	}

	static String onThread(final String sql, final String dialect, long stackSize) throws InterruptedException {
		final AtomicReference<Object> outcome = new AtomicReference<Object>();
		Thread thread = new Thread(null, new Runnable() {
			@Override
			public void run() {
				try {
					outcome.set(translate(sql, dialect));
				} catch (Throwable t) {
					outcome.set(t);
				}
			}
		}, "stack-" + stackSize, stackSize);
		thread.start();
		thread.join(600000);
		assertFalse(thread.isAlive(), "translation did not finish");
		assertTrue(outcome.get() instanceof String, dialect + ": " + outcome.get());
		return (String) outcome.get();
	}

	static void assertSameEverywhere(String sql) throws InterruptedException {
		for (String dialect : DIALECTS) {
			String reference = onThread(sql, dialect, 512L * 1024 * 1024);
			// At the guard's maximum depth every target translates; a clean RuntimeException is
			// still compared strictly, so a guard rejection would show here with its message.
			assertFalse(reference.startsWith(RuntimeException.class.getName()), dialect + ": " + reference);
			assertTrue(reference.equals(translate(sql, dialect)), dialect + ": the calling thread differs");
			assertTrue(reference.equals(onThread(sql, dialect, 256L * 1024)), dialect + ": a 256 KB thread differs");
		}
	}

	@Test
	void deepestNestedCase() throws Exception {
		assertSameEverywhere(nestedCase(MAX_CASE));
	}

	@Test
	void deepestNestedParentheses() throws Exception {
		assertSameEverywhere(nestedParens(MAX_PARENS));
	}

	@Test
	void oneLevelDeeperIsTheGuardError() throws Exception {
		for (String sql : new String[] { nestedCase(MAX_CASE + 1), nestedParens(MAX_PARENS + 1) }) {
			String out = onThread(sql, "postgresql", 256L * 1024);
			assertTrue(out.startsWith(RuntimeException.class.getName() + ": ") && out.contains("E_GUARD_"), out);
		}
		assertEquals("SELECT 1;", SqlTranslate.translateSql("SELECT 1;", "postgresql"));
	}
}
