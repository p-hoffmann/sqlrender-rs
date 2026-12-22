package org.ohdsi.sql;

/**
 * The JNI entry points of the {@code sqlrender_jni} native library (crate {@code sqlrender-jni}).
 * The signatures must match the exported {@code Java_org_ohdsi_sql_Native_*} symbols exactly.
 *
 * <p>Null handling, as implemented natively: a {@code null} {@code sql} or {@code target} throws
 * {@link RuntimeException}; a {@code null} {@code sessionId} or {@code tempSchema} means unset; a
 * {@code null} array is treated as empty; a {@code null} array element throws. Every error,
 * including a panic inside the engine, arrives as a {@link RuntimeException} whose message is the
 * core error text.
 */
final class Native {
	static {
		NativeLoader.load();
	}

	private Native() {
	}

	static native String translate(String sql, String target, String sessionId, String tempSchema);

	static native String translateSingle(String sql, String target, String sessionId, String tempSchema);

	static native String render(String sql, String[] names, String[] values);

	static native String[] renderCheck(String sql, String[] names, String[] values);

	static native String[] split(String sql);

	static native String[] check(String sql, String target);

	static native String generateSessionId();

	static native String globalSessionId();

	/** The target of each INSERT {@link #sparkHandleInsert} would rewrite, as written. */
	static native String[] sparkInsertTargets(String sql);

	/**
	 * The INSERTs of {@code sql} rewritten to name every table column; {@code columns[i]} are the
	 * columns of {@code tables[i]}, {@code null} where the lookup failed.
	 */
	static native String sparkHandleInsert(String sql, String[] tables, String[][] columns);

	/**
	 * Translates between any two engines (see {@link EngineTranslate}). Returns the statements, then
	 * {@code binds=<comma list>}, {@code columns=<n or empty>} and {@code terminated=<true|false>}.
	 */
	static native String[] translateBetween(String sql, String from, String to, String mode,
			String[] catalogRows, String[] paramTypes, String paramStyle);
}
