package org.ohdsi.sql;

/**
 * Splits SQL into statements.
 *
 * <p>The public static API is that of SqlRender 1.20.0's {@code org.ohdsi.sql.SqlSplit}, so this
 * class is a drop-in replacement. Splitting is done by the sqlrender-rs core through a native
 * library. Errors, including an out-of-memory condition inside a native call, are thrown as
 * {@link RuntimeException} whose message is the core's error text; a {@code null} {@code sql}
 * also throws {@link RuntimeException}.
 */
public class SqlSplit {

	/**
	 * Splits a string holding several SQL statements into the statements.
	 *
	 * @param sql The SQL string to split into separate statements
	 * @return An array of strings, one for each SQL statement
	 */
	public static String[] splitSql(String sql) {
		return Native.split(sql);
	}
}
