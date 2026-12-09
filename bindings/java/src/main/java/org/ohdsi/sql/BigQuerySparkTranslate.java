package org.ohdsi.sql;

import java.sql.Connection;
import java.sql.DriverManager;
import java.sql.ResultSet;
import java.sql.SQLException;
import java.sql.Statement;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/**
 * Spark helpers for SQL already translated to Spark.
 *
 * <p>The public static API is that of SqlRender 1.20.0's
 * {@code org.ohdsi.sql.BigQuerySparkTranslate}, so this class is a drop-in replacement.
 * {@link #sparkHandleInsert(String, Connection)} reads table columns over JDBC; the SQL rewrite
 * is done by the sqlrender-rs core through a native library. Errors from the native library are
 * thrown as {@link RuntimeException} whose message is the core's error text.
 *
 * <p>{@link #translatebigQuery(String)} and {@link #translateSpark(String)} are steps of
 * SqlRender's own translation that {@link SqlTranslate#translateSql(String, String)} already
 * applies for {@code bigquery} and {@code spark}; they throw
 * {@link UnsupportedOperationException}.
 */
public class BigQuerySparkTranslate {

	private static final String TRANSLATE_STEP = " is a step of SqlRender's translation; sqlrender-rs's "
			+ "SqlTranslate.translateSql already applies it when translating to ";

	/**
	 * Not supported: SqlRender's BigQuery post-processing, which
	 * {@link SqlTranslate#translateSql(String, String)} already applies for {@code bigquery}.
	 *
	 * @param sql The query to translate
	 * @return Never returns
	 * @throws UnsupportedOperationException always
	 */
	public static String translatebigQuery(String sql) {
		throw new UnsupportedOperationException("translatebigQuery" + TRANSLATE_STEP + "bigquery");
	}

	/**
	 * Not supported: SqlRender's Spark post-processing ({@code CREATE TABLE} as
	 * {@code SELECT ... INTO}), which {@link SqlTranslate#translateSql(String, String)} already
	 * applies for {@code spark}.
	 *
	 * @param sql The query to translate
	 * @return Never returns
	 * @throws UnsupportedOperationException always
	 */
	public static String translateSpark(String sql) {
		throw new UnsupportedOperationException("translateSpark" + TRANSLATE_STEP + "spark");
	}

	/**
	 * Like {@link #sparkHandleInsert(String, Connection)}, on a connection opened with
	 * {@link DriverManager#getConnection(String)} and closed before returning.
	 *
	 * @param sql              The Spark SQL to rewrite
	 * @param connectionString A JDBC connection string
	 * @return The SQL with its INSERT statements rewritten
	 * @throws SQLException if the connection cannot be opened
	 */
	public static String sparkHandleInsert(String sql, String connectionString) throws SQLException {
		try (Connection connection = DriverManager.getConnection(connectionString)) {
			return sparkHandleInsert(sql, connection);
		}
	}

	/**
	 * Rewrites each {@code INSERT INTO t (columns) VALUES (...)} and
	 * {@code INSERT INTO t (columns) <query>} of the Spark SQL {@code sql} to supply every column
	 * of {@code t}, in table order, {@code NULL} for the columns not listed: Spark rejects an
	 * INSERT into a Delta table that does not name every column.
	 *
	 * <p>The columns of each target are read with {@code show columns in <t>} (column
	 * {@code COL_NAME}, lower-cased), as SqlRender does; if that throws {@link SQLException} (no
	 * such table, not Spark), the statement is left unchanged. Statements and result sets are
	 * closed; the connection is not. Statements are joined with {@code ";\n"}, ending in
	 * {@code ;} if there are several or {@code sql} did. Where the output differs from SqlRender's
	 * is listed in the README.
	 *
	 * @param sql        The Spark SQL to rewrite
	 * @param connection A connection to the Spark server holding the target tables
	 * @return The SQL with its INSERT statements rewritten
	 * @throws SQLException never for a failed column lookup; declared as in SqlRender
	 */
	public static String sparkHandleInsert(String sql, Connection connection) throws SQLException {
		Map<String, String[]> columns = new LinkedHashMap<String, String[]>();
		for (String target : Native.sparkInsertTargets(sql))
			if (!columns.containsKey(target))
				columns.put(target, columnsOf(target, connection));
		String[] tables = columns.keySet().toArray(new String[0]);
		String[][] lists = columns.values().toArray(new String[0][]);
		return Native.sparkHandleInsert(sql, tables, lists);
	}

	/** The columns of {@code table} in table order, lower-cased; null if the query fails. */
	private static String[] columnsOf(String table, Connection connection) {
		try (Statement statement = connection.createStatement();
				ResultSet rs = statement.executeQuery("show columns in " + table)) {
			List<String> names = new ArrayList<String>();
			while (rs.next())
				names.add(rs.getString("COL_NAME").toLowerCase());
			return names.toArray(new String[0]);
		} catch (SQLException e) {
			return null;
		}
	}
}
