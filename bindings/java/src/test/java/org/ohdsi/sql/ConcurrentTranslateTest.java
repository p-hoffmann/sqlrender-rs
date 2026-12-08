package org.ohdsi.sql;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.util.ArrayList;
import java.util.Collections;
import java.util.HashSet;
import java.util.List;
import java.util.Set;
import java.util.concurrent.Callable;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.TimeUnit;

import org.junit.jupiter.api.Test;

/** Many threads translating, rendering and splitting at once get the single-threaded results. */
class ConcurrentTranslateTest {
	static final int THREADS = 16;
	static final int ROUNDS = 200;

	static final String[] DIALECTS = { "postgresql", "oracle", "sql server", "redshift", "duckdb", "spark",
			"bigquery", "snowflake" };
	static final String SQL = "SELECT TOP 10 a, DATEADD(day, 1, b) AS c INTO #t FROM s.x WHERE y = 'café';";

	@Test
	void concurrentCallsMatchSequentialResults() throws Exception {
		final String[] expected = new String[DIALECTS.length];
		for (int i = 0; i < DIALECTS.length; i++)
			expected[i] = translate(i);
		final String global = SqlTranslate.getGlobalSessionId();
		final Set<String> generated = Collections.synchronizedSet(new HashSet<String>());

		ExecutorService pool = Executors.newFixedThreadPool(THREADS);
		try {
			List<Future<Integer>> futures = new ArrayList<Future<Integer>>();
			for (int t = 0; t < THREADS; t++) {
				final int offset = t;
				futures.add(pool.submit(new Callable<Integer>() {
					@Override
					public Integer call() {
						int done = 0;
						for (int r = 0; r < ROUNDS; r++) {
							int i = (r + offset) % DIALECTS.length;
							assertEquals(expected[i], translate(i), DIALECTS[i]);
							assertEquals("SELECT " + r,
									SqlRender.renderSql("SELECT @n", new String[] { "n" }, new String[] { "" + r }));
							assertEquals(2, SqlSplit.splitSql("SELECT 1; SELECT 2;").length);
							assertEquals(global, SqlTranslate.getGlobalSessionId());
							generated.add(SqlTranslate.generateSessionId());
							done++;
						}
						return done;
					}
				}));
			}
			int total = 0;
			for (Future<Integer> f : futures)
				total += f.get(5, TimeUnit.MINUTES);
			assertEquals(THREADS * ROUNDS, total);
		} finally {
			pool.shutdownNow();
		}
		// Random 8-character ids: collisions are possible in theory, not in 3200 draws in practice.
		assertTrue(generated.size() > THREADS * ROUNDS - 2, "distinct generated ids: " + generated.size());
	}

	private static String translate(int i) {
		try {
			return SqlTranslate.translateSql(SQL, DIALECTS[i], "abcd1234", "scratch");
		} catch (RuntimeException e) {
			return "ERROR: " + e.getMessage();
		}
	}
}
