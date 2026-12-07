package org.ohdsi.sql;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.util.concurrent.atomic.AtomicReference;

import org.junit.jupiter.api.Test;

/**
 * Errors inside the native code, including the core's guard stopping a runaway translation, reach
 * Java as {@link RuntimeException} and leave the JVM working.
 */
class PanicBecomesErrorTest {

	static String nested(int depth) {
		StringBuilder sb = new StringBuilder("SELECT ");
		for (int i = 0; i < depth; i++)
			sb.append('(');
		sb.append('1');
		for (int i = 0; i < depth; i++)
			sb.append(')');
		return sb.toString();
	}

	@Test
	void guardErrorBecomesRuntimeException() {
		// Deeper than polyglot's depth limit: the core's guard stops it with an E_GUARD_ error.
		RuntimeException e = assertThrows(RuntimeException.class,
				() -> SqlTranslate.translateSql(nested(5000), "duckdb"));
		assertEquals(RuntimeException.class, e.getClass());
		assertTrue(e.getMessage().contains("E_GUARD_"), e.getMessage());
		// The JVM goes on.
		assertEquals("SELECT 1;", SqlTranslate.translateSql("SELECT 1;", "postgresql"));
	}

	@Test
	void nullSqlIsRuntimeException() {
		RuntimeException e = assertThrows(RuntimeException.class,
				() -> SqlTranslate.translateSql(null, "postgresql"));
		assertTrue(e.getMessage().contains("sql must not be null"), e.getMessage());
		assertThrows(RuntimeException.class, () -> SqlSplit.splitSql(null));
		assertThrows(RuntimeException.class, () -> SqlRender.renderSql(null, null, null));
		assertThrows(RuntimeException.class, () -> SqlTranslate.translateSql("SELECT 1;", null));
		assertEquals("SELECT 1;", SqlTranslate.translateSql("SELECT 1;", "postgresql"));
	}

	/** Translates on a new thread with the given stack size; returns the result or what was thrown. */
	static Object translateOnThread(final String sql, long stackSize) throws InterruptedException {
		final AtomicReference<Object> outcome = new AtomicReference<Object>();
		Thread thread = new Thread(null, new Runnable() {
			@Override
			public void run() {
				try {
					outcome.set(SqlTranslate.translateSql(sql, "postgresql"));
				} catch (Throwable t) {
					outcome.set(t);
				}
			}
		}, "stack-" + stackSize, stackSize);
		thread.start();
		thread.join(120000);
		assertFalse(thread.isAlive(), "translation did not finish");
		assertNotNull(outcome.get());
		return outcome.get();
	}

	@Test
	void deepNestingOnASmallStackNeverCrashes() throws Exception {
		// The native library must not overflow a small Java thread stack (that kills the JVM):
		// a correct result or a RuntimeException. Without the native side switching to a larger
		// stack, even the shallow statement crashed the JVM on a debug build.
		for (int depth : new int[] { 1, 300 }) {
			String sql = nested(depth);
			Object reference = translateOnThread(sql, 256L * 1024 * 1024);
			assertTrue(reference instanceof String, "on a large stack: " + reference);
			Object result = translateOnThread(sql, 256L * 1024);
			if (result instanceof String)
				assertEquals(reference, result, "depth " + depth);
			else
				assertEquals(RuntimeException.class, result.getClass(), "depth " + depth + ": " + result);
		}
		assertEquals("SELECT 1;", SqlTranslate.translateSql("SELECT 1;", "postgresql"));
	}
}
