package org.ohdsi.sql;

/**
 * Translates OHDSI SQL (SQL Server dialect with OHDSI conventions) into other SQL dialects.
 *
 * <p>The public static API is that of SqlRender 1.20.0's {@code org.ohdsi.sql.SqlTranslate}, so this
 * class is a drop-in replacement. Translation is done by the sqlrender-rs core through a native
 * library, not by SqlRender's replacement patterns. Consequently loading replacement patterns
 * throws {@link UnsupportedOperationException}: {@link #setReplacementPatterns(String)} always,
 * {@link #translateSqlWithPath} and {@link #translateSingleStatementSqlWithPath} for a non-null
 * path. A {@code null} path means the built-in translation, as in SqlRender.
 *
 * <p>Errors from the native library, including the core's errors and an out-of-memory condition
 * inside a native call, are thrown as {@link RuntimeException} whose message is the core's error
 * text. A {@code null} {@code sql} or {@code targetDialect} also throws {@link RuntimeException}.
 */
public class SqlTranslate {
	/**
	 * The length of a session id. Informational: changing it has no effect on the native library.
	 */
	public static int SESSION_ID_LENGTH = 8;
	/**
	 * The table name length {@link #check(String, String)} warns above (PostgreSQL's default
	 * limit). Informational: changing it has no effect on the native library.
	 */
	public static int MAX_TABLE_NAME_LENGTH = 63;

	static final String SQL_SERVER = "sql server";

	private static final String NO_PATTERNS = "sqlrender-rs translates with its own engine, not with "
			+ "SqlRender's replacement patterns, so a replacement pattern file cannot be used";

	/** SqlRender ignores the source dialect, so null is taken as its only value, "sql server". */
	private static void requireSqlServerSource(String sourceDialect) {
		if (sourceDialect != null && !SQL_SERVER.equalsIgnoreCase(sourceDialect.trim()))
			throw new UnsupportedOperationException("Source dialect '" + sourceDialect
					+ "' is not supported: sqlrender-rs, like SqlRender, only translates from '" + SQL_SERVER
					+ "'");
	}

	/**
	 * Translates SQL from one dialect into another.
	 *
	 * @param sql           The SQL to be translated
	 * @param sourceDialect The source dialect. Only "sql server" (case ignored) or null is
	 *                      supported; any other value throws {@link UnsupportedOperationException}
	 * @param targetDialect The target dialect, for example "oracle", "postgresql" or "redshift"
	 * @return The translated SQL
	 * @deprecated Use {@link #translateSql(String, String)}; the source dialect is always SQL Server.
	 */
	@Deprecated
	public static String translateSql(String sql, String sourceDialect, String targetDialect) {
		requireSqlServerSource(sourceDialect);
		return translateSql(sql, targetDialect);
	}

	/**
	 * Translates SQL Server SQL into the target dialect, using the global session id and no temp
	 * emulation schema. Trailing semicolons are kept; {@link SqlSplit#splitSql(String)} removes them.
	 *
	 * @param sql           The SQL to be translated
	 * @param targetDialect The target dialect, for example "oracle", "postgresql" or "redshift"
	 * @return The translated SQL
	 */
	public static String translateSql(String sql, String targetDialect) {
		return translateSql(sql, targetDialect, null, null);
	}

	/**
	 * Translates SQL from one dialect into another.
	 *
	 * @param sql              The SQL to be translated
	 * @param sourceDialect    The source dialect. Only "sql server" (case ignored) or null is
	 *                         supported; any other value throws {@link UnsupportedOperationException}
	 * @param targetDialect    The target dialect, for example "oracle", "postgresql" or "redshift"
	 * @param sessionId        An alphanumeric string used to make temp table names unique, preferably
	 *                         from {@link #generateSessionId()}. If null, the global session id is used.
	 * @param oracleTempSchema The schema in which temp tables are emulated on platforms without
	 *                         native temp tables. If null, no schema is prefixed.
	 * @return The translated SQL
	 * @deprecated Use {@link #translateSql(String, String, String, String)}.
	 */
	@Deprecated
	public static String translateSql(String sql, String sourceDialect, String targetDialect, String sessionId,
			String oracleTempSchema) {
		requireSqlServerSource(sourceDialect);
		return translateSql(sql, targetDialect, sessionId, oracleTempSchema);
	}

	/**
	 * Translates SQL Server SQL into the target dialect. Trailing semicolons are kept;
	 * {@link SqlSplit#splitSql(String)} removes them.
	 *
	 * @param sql                 The SQL to be translated
	 * @param targetDialect       The target dialect, for example "oracle", "postgresql" or "redshift"
	 * @param sessionId           An alphanumeric string used to make temp table names unique,
	 *                            preferably from {@link #generateSessionId()}. If null, the global
	 *                            session id is used.
	 * @param tempEmulationSchema The schema in which temp tables are emulated on platforms without
	 *                            native temp tables. If null, no schema is prefixed.
	 * @return The translated SQL
	 */
	public static String translateSql(String sql, String targetDialect, String sessionId, String tempEmulationSchema) {
		return Native.translate(sql, targetDialect, sessionId, tempEmulationSchema);
	}

	/**
	 * Translates one SQL Server statement into the target dialect and removes its trailing
	 * semicolon. Throws {@link RuntimeException} if the SQL holds more than one statement.
	 *
	 * @param sql           The SQL to be translated
	 * @param targetDialect The target dialect, for example "oracle", "postgresql" or "redshift"
	 * @return The translated SQL
	 */
	public static String translateSingleStatementSql(String sql, String targetDialect) {
		return translateSingleStatementSql(sql, targetDialect, null, null);
	}

	/**
	 * Translates one SQL Server statement into the target dialect and removes its trailing
	 * semicolon. Throws {@link RuntimeException} if the SQL holds more than one statement.
	 *
	 * @param sql                 The SQL to be translated
	 * @param targetDialect       The target dialect, for example "oracle", "postgresql" or "redshift"
	 * @param sessionId           An alphanumeric string used to make temp table names unique,
	 *                            preferably from {@link #generateSessionId()}. If null, the global
	 *                            session id is used.
	 * @param tempEmulationSchema The schema in which temp tables are emulated on platforms without
	 *                            native temp tables. If null, no schema is prefixed.
	 * @return The translated SQL
	 */
	public static String translateSingleStatementSql(String sql, String targetDialect, String sessionId,
			String tempEmulationSchema) {
		return Native.translateSingle(sql, targetDialect, sessionId, tempEmulationSchema);
	}

	/**
	 * With a {@code null} {@code pathToReplacementPatterns} (SqlRender: use the built-in patterns),
	 * the same as {@link #translateSingleStatementSql(String, String, String, String)}. Any other
	 * path throws {@link UnsupportedOperationException}, because sqlrender-rs does not translate
	 * with replacement patterns.
	 *
	 * @param sql                       The SQL to be translated
	 * @param targetDialect             The target dialect
	 * @param sessionId                 The session id
	 * @param tempEmulationSchema       The temp emulation schema
	 * @param pathToReplacementPatterns Must be {@code null}
	 * @return The translated SQL
	 */
	public static String translateSingleStatementSqlWithPath(String sql, String targetDialect, String sessionId,
			String tempEmulationSchema, String pathToReplacementPatterns) {
		if (pathToReplacementPatterns == null)
			return translateSingleStatementSql(sql, targetDialect, sessionId, tempEmulationSchema);
		throw new UnsupportedOperationException("translateSingleStatementSqlWithPath is not supported: "
				+ NO_PATTERNS + ". Use translateSingleStatementSql(sql, targetDialect, sessionId, "
				+ "tempEmulationSchema) instead.");
	}

	/**
	 * With a {@code null} {@code pathToReplacementPatterns} (SqlRender: use the built-in patterns),
	 * the same as {@link #translateSql(String, String, String, String)}. Any other path throws
	 * {@link UnsupportedOperationException}, because sqlrender-rs does not translate with
	 * replacement patterns.
	 *
	 * @param sql                       The SQL to be translated
	 * @param targetDialect             The target dialect
	 * @param sessionId                 The session id
	 * @param tempEmulationSchema       The temp emulation schema
	 * @param pathToReplacementPatterns Must be {@code null}
	 * @return The translated SQL
	 */
	public static String translateSqlWithPath(String sql, String targetDialect, String sessionId,
			String tempEmulationSchema, String pathToReplacementPatterns) {
		if (pathToReplacementPatterns == null)
			return translateSql(sql, targetDialect, sessionId, tempEmulationSchema);
		throw new UnsupportedOperationException("translateSqlWithPath is not supported: " + NO_PATTERNS
				+ ". Use translateSql(sql, targetDialect, sessionId, tempEmulationSchema) instead.");
	}

	/**
	 * Generates a random string that can be used as a unique session identifier: a letter
	 * followed by letters and digits, {@link #SESSION_ID_LENGTH} characters long.
	 *
	 * @return A new session id
	 */
	public static String generateSessionId() {
		return Native.generateSessionId();
	}

	/**
	 * Checks SQL for problems on the target dialect, such as table names that are too long.
	 *
	 * @param sql           The SQL to check
	 * @param targetDialect The target dialect
	 * @return The warnings, empty if there are none
	 */
	public static String[] check(String sql, String targetDialect) {
		return Native.check(sql, targetDialect);
	}

	/**
	 * Not supported: always throws {@link UnsupportedOperationException}, because sqlrender-rs does
	 * not translate with replacement patterns.
	 *
	 * @param pathToReplacementPatterns The path of a replacement pattern csv file
	 */
	public static void setReplacementPatterns(String pathToReplacementPatterns) {
		throw new UnsupportedOperationException("setReplacementPatterns is not supported: " + NO_PATTERNS + ".");
	}

	/**
	 * Gets the global session id, used when no session id is given. It is generated once per
	 * process and prefixed to temp table names in the temp emulation schema to avoid collisions
	 * between sessions.
	 *
	 * @return The global session id
	 */
	public static String getGlobalSessionId() {
		return Native.globalSessionId();
	}
}
