package org.ohdsi.sql;

import java.util.ArrayList;
import java.util.Collection;
import java.util.Iterator;
import java.util.List;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * String helpers.
 *
 * <p>The public static API (and the public nested class {@link Token}) is that of SqlRender
 * 1.20.0's {@code org.ohdsi.sql.StringUtils}, so this class is a drop-in replacement. It is plain
 * Java: no native call. Behaviour matches SqlRender's (checked against recordings of it in
 * {@code fixtures/sqlrender/spark_insert.json}) except where SqlRender fails:
 * {@link #tokenizeSql(String)} on SQL ending in {@code -} or {@code /}, {@link #replaceAll} with
 * an empty search string, and {@link Token#Token(Token)}, which here also copies
 * {@link Token#inQuotes}.
 */
public class StringUtils {

	/** A single- or double-quoted string whose own quote may appear inside only doubled. */
	public static final String REGEX_ESCAPED_APOSTROPHES = "(['\"])((?!\\1).|\\1{2})*\\1";

	/** The word after {@code --} that makes it a hint rather than a comment. */
	public static final String HINT_KEY_WORD = "hint";

	private static final Pattern ESCAPED_APOSTROPHES = Pattern.compile(REGEX_ESCAPED_APOSTROPHES);

	/**
	 * {@code string} with the character at {@code pos} replaced by {@code ch}.
	 *
	 * @throws StringIndexOutOfBoundsException if {@code pos} is not an index of {@code string}
	 */
	public static String replaceCharAt(String string, int pos, char ch) {
		StringBuilder b = new StringBuilder(string);
		b.setCharAt(pos, ch);
		return b.toString();
	}

	/**
	 * {@code string} with the characters from {@code start} to {@code end} (exclusive) replaced by
	 * {@code replacement}; an {@code end} past the string's end replaces the whole rest.
	 */
	public static String replace(String string, int start, int end, String replacement) {
		String rest = end > string.length() ? "" : string.substring(end);
		return string.substring(0, start) + replacement + rest;
	}

	/**
	 * {@code result} with each occurrence of {@code search} replaced by {@code replace}, scanning
	 * left to right; the scan resumes right after each replacement, so a replacement can combine
	 * with the following text into a new match ({@code replaceAll("aaaa", "aa", "a")} is
	 * {@code "aa"}). An empty {@code search} leaves {@code result} unchanged (SqlRender loops
	 * forever).
	 */
	public static String replaceAll(String result, String search, String replace) {
		if (search.isEmpty())
			return result;
		StringBuilder b = new StringBuilder(result);
		int from = 0;
		int at;
		while ((at = b.indexOf(search, from)) != -1) {
			b.replace(at, at + search.length(), replace);
			from = at + replace.length();
		}
		return b.toString();
	}

	/** A token of {@link StringUtils#tokenizeSql(String)}. */
	public static class Token {
		/** Offset of the first character. */
		public int start;
		/** Offset after the last character. */
		public int end;
		/** The token's text. */
		public String text;
		/** Whether the token is inside a quoted string (an opening quote is not). */
		public boolean inQuotes = false;

		/** A copy of {@code other}. */
		public Token(Token other) {
			start = other.start;
			end = other.end;
			text = other.text;
			inQuotes = other.inQuotes;
		}

		public Token() {
		}

		/** Whether the text is only letters, digits and underscores. */
		public boolean isIdentifier() {
			for (char c : text.toCharArray())
				if (c != '_' && !Character.isLetterOrDigit(c))
					return false;
			return true;
		}
	}

	private static Token token(int start, int end, String sql, boolean inQuotes) {
		Token t = new Token();
		t.start = start;
		t.end = end;
		t.text = sql.substring(start, end);
		t.inQuotes = inQuotes;
		return t;
	}

	private static boolean isWordChar(char c) {
		return c == '_' || c == '@' || Character.isLetterOrDigit(c);
	}

	/**
	 * Splits SQL into tokens: each run of letters, digits, underscores and {@code @} is a token,
	 * and so is every other character except white space. Comments ({@code --} to the end of the
	 * line, and block comments) give no tokens, except that {@code --hint} is not a
	 * comment. Quotes do not group: {@code 'a b'} gives {@code '}, {@code a}, {@code b},
	 * {@code '}, with {@link Token#inQuotes} set on all but the opening quote.
	 */
	public static List<Token> tokenizeSql(String sql) {
		List<Token> tokens = new ArrayList<Token>();
		int n = sql.length();
		int wordStart = 0;
		boolean lineComment = false;
		boolean blockComment = false;
		boolean single = false;
		boolean dbl = false;
		for (int i = 0; i < n; i++) {
			char c = sql.charAt(i);
			if (lineComment) {
				if (c == '\n') {
					lineComment = false;
					wordStart = i + 1;
				}
				continue;
			}
			if (blockComment) {
				if (c == '/' && i > 0 && sql.charAt(i - 1) == '*') {
					blockComment = false;
					wordStart = i + 1;
				}
				continue;
			}
			if (isWordChar(c))
				continue;
			boolean quoted = single || dbl;
			if (i > wordStart)
				tokens.add(token(wordStart, i, sql, quoted));
			char next = i + 1 < n ? sql.charAt(i + 1) : '\0';
			boolean hint = n - i >= 6 && sql.startsWith(HINT_KEY_WORD, i + 2);
			if (!quoted && c == '-' && next == '-' && !hint) {
				lineComment = true;
			} else if (!quoted && c == '/' && next == '*') {
				blockComment = true;
			} else if (!Character.isWhitespace(c)) {
				tokens.add(token(i, i + 1, sql, quoted));
				if (c == '\'' && !dbl)
					single = !single;
				else if (c == '"' && !single)
					dbl = !dbl;
			}
			wordStart = i + 1;
		}
		if (n > wordStart && !lineComment && !blockComment)
			tokens.add(token(wordStart, n, sql, single || dbl));
		return tokens;
	}

	/**
	 * {@code string} split at each {@code delimiter} that is neither inside double quotes nor
	 * escaped with a backslash. Quotes and backslashes are kept. An empty string gives one empty
	 * part.
	 */
	public static List<String> safeSplit(String string, char delimiter) {
		List<String> parts = new ArrayList<String>();
		int partStart = 0;
		boolean inQuotes = false;
		boolean escaped = false;
		for (int i = 0; i < string.length(); i++) {
			char c = string.charAt(i);
			if (!escaped && c == '"')
				inQuotes = !inQuotes;
			if (!escaped && !inQuotes && c == delimiter) {
				parts.add(string.substring(partStart, i));
				partStart = i + 1;
			}
			escaped = c == '\\' && !escaped;
		}
		parts.add(string.substring(partStart));
		return parts;
	}

	/** The elements' {@code toString()} joined with {@code delimiter}. */
	public static String join(Collection<?> s, String delimiter) {
		StringBuilder b = new StringBuilder();
		for (Iterator<?> it = s.iterator(); it.hasNext();) {
			b.append(it.next().toString());
			if (it.hasNext())
				b.append(delimiter);
		}
		return b.toString();
	}

	/**
	 * {@code val} split around the matches of {@code regex}, keeping them: the text before each
	 * match (possibly empty), the match, and finally the text after the last match if not empty.
	 */
	public static List<String> splitAndKeep(String val, String regex) {
		return splitAndKeep(val, Pattern.compile(regex));
	}

	private static List<String> splitAndKeep(String val, Pattern pattern) {
		List<String> parts = new ArrayList<String>();
		Matcher m = pattern.matcher(val);
		int done = 0;
		while (m.find()) {
			parts.add(val.substring(done, m.start()));
			parts.add(m.group());
			done = m.end();
		}
		if (done < val.length())
			parts.add(val.substring(done));
		return parts;
	}

	/**
	 * Rewrites each quoted string of {@code val} that contains a doubled quote ({@code ''}) as a
	 * {@code CONCAT} of its pieces, with the doubled quote as {@code '\047'}:
	 * {@code 'escaped '' string'} becomes {@code CONCAT('escaped ','\047',' string')}. In the
	 * pieces, single quotes are dropped, a backslash is doubled, {@code "} becomes {@code \042}
	 * and {@code /} becomes {@code \/}. Other text is kept.
	 *
	 * @param val source string to be modified
	 * @return modified string or original string if no escapes
	 */
	public static String replaceWithConcat(String val) {
		StringBuilder out = new StringBuilder();
		for (String part : splitAndKeep(val, ESCAPED_APOSTROPHES)) {
			boolean rewrite = part.contains("''") && !part.equals("''")
					&& ESCAPED_APOSTROPHES.matcher(part).matches();
			out.append(rewrite ? concat(part) : part);
		}
		return out.toString();
	}

	private static String concat(String quoted) {
		List<String> pieces = new ArrayList<String>();
		for (String piece : splitAndKeep(quoted, "''")) {
			String body = piece.equals("''") ? "\\047"
					: piece.replace("'", "").replace("\\", "\\\\").replace("\"", "\\042").replace("/", "\\/");
			pieces.add("'" + body + "'");
		}
		return "CONCAT(" + join(pieces, ",") + ")";
	}
}
