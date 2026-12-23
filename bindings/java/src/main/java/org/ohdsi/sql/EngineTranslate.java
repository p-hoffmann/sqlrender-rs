package org.ohdsi.sql;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;
import java.util.Locale;

/**
 * Translates SQL from any supported engine to any other, through the sqlrender-rs core's
 * any-to-any API. Unlike {@link SqlTranslate} (a drop-in for SqlRender) this is new API.
 *
 * <p>Modes: {@code compatible} (SqlRender's output, OHDSI SQL input, {@code from} "sql server"),
 * {@code preserving} (verified mappings or polyglot) and {@code exact} (results proven identical;
 * needs a catalog, each engine reading its own tables of the same names; the pairs the probes
 * prove, such as HANA to DuckDB and PostgreSQL to HANA).
 *
 * <p>Errors are {@link RuntimeException}s whose message is the core's text, which never contains
 * parameter values; an unknown mode is an {@link IllegalArgumentException}.
 */
public final class EngineTranslate {
	/** The modes, as {@code translate} takes them. */
	public static final List<String> MODES = Collections
			.unmodifiableList(Arrays.asList("compatible", "preserving", "exact"));

	private EngineTranslate() {
	}

	/**
	 * What the value of one parameter must be for an {@code exact} translation to hold. A used
	 * parameter's value must also be null or of its type (a text, or an integer within the integer
	 * type's range); a used parameter of any other type admits no value. Where a value is not
	 * admitted, the statement must run on the source engine.
	 */
	public static final class Admit {
		/** Whether the statement binds the parameter. */
		public final boolean used;
		/** Whether a text value must be ASCII. */
		public final boolean ascii;
		/** The longest text value in UTF-16 code units, or -1 for no limit. */
		public final int maxTextUnits;

		Admit(boolean used, boolean ascii, int maxTextUnits) {
			this.used = used;
			this.ascii = ascii;
			this.maxTextUnits = maxTextUnits;
		}
	}

	/** A translation. */
	public static final class Result {
		/** The target's statements, each without its terminating semicolon. */
		public final List<String> statements;
		/** Whether {@link #sql()} ends in a semicolon. */
		public final boolean terminated;
		/** For each parameter marker of the output, the index of the input parameter it binds. */
		public final int[] binds;
		/** The number of result columns, or -1 where the translation does not know it. */
		public final int columns;
		/**
		 * The mode that ran: "preserving" where "exact" was asked for without catalog rows.
		 */
		public final String mode;
		/**
		 * One rule per parameter type given, in order ({@code exact} only; empty otherwise). The
		 * caller must check every execution's values against them before binding.
		 */
		public final List<Admit> admits;

		Result(List<String> statements, boolean terminated, int[] binds, int columns, String mode,
				List<Admit> admits) {
			this.statements = Collections.unmodifiableList(statements);
			this.terminated = terminated;
			this.binds = binds;
			this.columns = columns;
			this.mode = mode;
			this.admits = Collections.unmodifiableList(admits);
		}

		/** The statements as one text, joined with ";\n" and ending in ";" iff {@link #terminated}. */
		public String sql() {
			String joined = String.join(";\n", statements);
			return terminated ? joined + ";" : joined;
		}
	}

	/**
	 * Translates {@code sql} from engine {@code from} to engine {@code to}.
	 *
	 * @param sql         The SQL
	 * @param from        The source engine, for example "sql server", "duckdb" or "hana"
	 * @param to          The target engine
	 * @param mode        "compatible", "preserving" or "exact" (case ignored)
	 * @param catalogRows The target's catalog, one {@code "schema\ttable\tcolumn\ttype[\tsource_type]"}
	 *                    per column, or null
	 * @param paramTypes  The neutral type of each positional parameter ("int32", "text",
	 *                    "decimal(10,2)", ...), or null
	 * @param paramStyle  How parameters are written in the output: "question" or "dollar"; null is
	 *                    "question", and in mode "exact" the style the target reads
	 * @return The translation
	 * @throws IllegalArgumentException for an unknown mode
	 */
	public static Result translate(String sql, String from, String to, String mode, String[] catalogRows,
			String[] paramTypes, String paramStyle) {
		if (mode == null || !MODES.contains(mode.trim().toLowerCase(Locale.ROOT)))
			throw new IllegalArgumentException("Unknown mode '" + mode + "'; valid modes: " + String.join(", ", MODES));
		String[] out = Native.translateBetween(sql, from, to, mode, catalogRows, paramTypes, paramStyle);
		int n = out.length - 5;
		if (n < 0)
			throw new IllegalStateException("The native library returned " + out.length + " elements");
		List<String> statements = new ArrayList<String>(Arrays.asList(out).subList(0, n));
		return new Result(statements, "true".equals(trailer(out[n + 2], "terminated=")),
				parseBinds(trailer(out[n], "binds=")), parseColumns(trailer(out[n + 1], "columns=")),
				trailer(out[n + 3], "mode="), parseAdmits(trailer(out[n + 4], "admits=")));
	}

	/** The rules of {@code used:ascii:max,...} (max empty: no limit). */
	private static List<Admit> parseAdmits(String list) {
		List<Admit> admits = new ArrayList<Admit>();
		if (list.isEmpty())
			return admits;
		for (String rule : list.split(",")) {
			String[] parts = rule.split(":", -1);
			if (parts.length != 3)
				throw new IllegalStateException("Unexpected parameter rule from the native library");
			admits.add(new Admit("true".equals(parts[0]), "true".equals(parts[1]),
					parts[2].isEmpty() ? -1 : Integer.parseInt(parts[2])));
		}
		return admits;
	}

	private static String trailer(String element, String prefix) {
		if (!element.startsWith(prefix))
			throw new IllegalStateException("Expected '" + prefix + "' from the native library");
		return element.substring(prefix.length());
	}

	private static int[] parseBinds(String list) {
		if (list.isEmpty())
			return new int[0];
		String[] parts = list.split(",");
		int[] binds = new int[parts.length];
		for (int i = 0; i < parts.length; i++)
			binds[i] = Integer.parseInt(parts[i]);
		return binds;
	}

	private static int parseColumns(String n) {
		return n.isEmpty() ? -1 : Integer.parseInt(n);
	}
}
