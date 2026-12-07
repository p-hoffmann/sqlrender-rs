package org.ohdsi.sql;

/**
 * Renders parameterized OHDSI SQL.
 *
 * <p>The public static API is that of SqlRender 1.20.0's {@code org.ohdsi.sql.SqlRender}, so this
 * class is a drop-in replacement. Rendering is done by the sqlrender-rs core through a native
 * library.
 *
 * <p>Errors from the native library, including an out-of-memory condition inside a native call,
 * are thrown as {@link RuntimeException} whose message is the core's error text. A {@code null}
 * {@code sql} or a {@code null} array element also throws {@link RuntimeException}.
 */
public class SqlRender {

	/**
	 * Escapes each {@code $} with a backslash, so the string can be used as a regular expression
	 * replacement (see {@link java.util.regex.Matcher#appendReplacement}).
	 *
	 * @param s The string to escape
	 * @return The escaped string
	 */
	public static String escapeDollarSign(String s) {
		return s.replace("$", "\\$");
	}

	/**
	 * Renders parameterized SQL into SQL that can be sent to the server. Syntax:
	 * <ul>
	 * <li>{@code @parameterName}: replaced with the parameter's value.</li>
	 * <li>{@code {DEFAULT @parameterName = parameterValue}}: a default value.</li>
	 * <li>{@code {condition}?{then}:{else}}: turns blocks of SQL on or off.</li>
	 * </ul>
	 *
	 * <p>Deliberate difference from SqlRender: {@code parameters} and {@code values} must have the
	 * same length, otherwise a {@link RuntimeException} is thrown (as in the sqlrender-rs R
	 * binding). SqlRender ignores extra values and throws {@link ArrayIndexOutOfBoundsException}
	 * when there are too few. A {@code null} array counts as an empty one: both arrays
	 * {@code null} means no parameters, but one {@code null} array next to a non-empty one is a
	 * length mismatch.
	 *
	 * @param sql        The parameterized SQL
	 * @param parameters The names of the parameters (without the {@code @} sign)
	 * @param values     The values of the parameters
	 * @return The rendered SQL
	 */
	public static String renderSql(String sql, String[] parameters, String[] values) {
		return Native.render(sql, parameters, values);
	}

	/**
	 * Checks parameterized SQL against the parameters given, for example parameters that do not
	 * occur in the SQL. As in SqlRender, {@code values} is not used.
	 *
	 * @param sql        The parameterized SQL
	 * @param parameters The names of the parameters (without the {@code @} sign); null means none
	 * @param values     The values of the parameters (not used)
	 * @return The warnings, empty if there are none
	 */
	public static String[] check(String sql, String[] parameters, String[] values) {
		return Native.renderCheck(sql, parameters, values);
	}
}
