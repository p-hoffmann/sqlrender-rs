package org.ohdsi.sql;

import static org.junit.jupiter.api.Assertions.assertEquals;

import java.lang.reflect.Constructor;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.lang.reflect.Modifier;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;

import org.junit.jupiter.api.Test;

/**
 * The public static API is exactly SqlRender 1.20.0's.
 *
 * <p>The expected list was generated once from SqlRender's source at tag {@code v1.20.0} (commit
 * {@code 0a35655}, the commit {@code fixtures/sqlrender/translate.json} is taken from): its
 * {@code java/} directory was compiled with javac and the public static methods and fields of
 * {@code SqlTranslate}, {@code SqlRender} and {@code SqlSplit} were listed by reflection in this
 * same format ({@link Method#toString()}, {@code @Deprecated} when annotated, and
 * {@link Field#toString()} with the field's value), then sorted. Those of
 * {@code BigQuerySparkTranslate} and {@code StringUtils}, and the members of the public nested
 * class {@code StringUtils.Token}, were listed the same way from the {@code SqlRender.jar} of the
 * SqlRender 1.20.0 R package.
 */
class SignatureParityTest {
	static final List<String> SQLRENDER_1_20_0 = Arrays.asList(
			"public static final java.lang.String org.ohdsi.sql.StringUtils.HINT_KEY_WORD = hint",
			"public static final java.lang.String org.ohdsi.sql.StringUtils.REGEX_ESCAPED_APOSTROPHES = (['\"])((?!\\1).|\\1{2})*\\1",
			"public static int org.ohdsi.sql.SqlTranslate.MAX_TABLE_NAME_LENGTH = 63",
			"public static int org.ohdsi.sql.SqlTranslate.SESSION_ID_LENGTH = 8",
			"public static java.lang.String org.ohdsi.sql.BigQuerySparkTranslate.sparkHandleInsert(java.lang.String,java.lang.String) throws java.sql.SQLException",
			"public static java.lang.String org.ohdsi.sql.BigQuerySparkTranslate.sparkHandleInsert(java.lang.String,java.sql.Connection) throws java.sql.SQLException",
			"public static java.lang.String org.ohdsi.sql.BigQuerySparkTranslate.translateSpark(java.lang.String)",
			"public static java.lang.String org.ohdsi.sql.BigQuerySparkTranslate.translatebigQuery(java.lang.String)",
			"public static java.lang.String org.ohdsi.sql.SqlRender.escapeDollarSign(java.lang.String)",
			"public static java.lang.String org.ohdsi.sql.SqlRender.renderSql(java.lang.String,java.lang.String[],java.lang.String[])",
			"public static java.lang.String org.ohdsi.sql.SqlTranslate.generateSessionId()",
			"public static java.lang.String org.ohdsi.sql.SqlTranslate.getGlobalSessionId()",
			"public static java.lang.String org.ohdsi.sql.SqlTranslate.translateSingleStatementSql(java.lang.String,java.lang.String)",
			"public static java.lang.String org.ohdsi.sql.SqlTranslate.translateSingleStatementSql(java.lang.String,java.lang.String,java.lang.String,java.lang.String)",
			"public static java.lang.String org.ohdsi.sql.SqlTranslate.translateSingleStatementSqlWithPath(java.lang.String,java.lang.String,java.lang.String,java.lang.String,java.lang.String)",
			"public static java.lang.String org.ohdsi.sql.SqlTranslate.translateSql(java.lang.String,java.lang.String)",
			"public static java.lang.String org.ohdsi.sql.SqlTranslate.translateSql(java.lang.String,java.lang.String,java.lang.String) @Deprecated",
			"public static java.lang.String org.ohdsi.sql.SqlTranslate.translateSql(java.lang.String,java.lang.String,java.lang.String,java.lang.String)",
			"public static java.lang.String org.ohdsi.sql.SqlTranslate.translateSql(java.lang.String,java.lang.String,java.lang.String,java.lang.String,java.lang.String) @Deprecated",
			"public static java.lang.String org.ohdsi.sql.SqlTranslate.translateSqlWithPath(java.lang.String,java.lang.String,java.lang.String,java.lang.String,java.lang.String)",
			"public static java.lang.String org.ohdsi.sql.StringUtils.join(java.util.Collection,java.lang.String)",
			"public static java.lang.String org.ohdsi.sql.StringUtils.replace(java.lang.String,int,int,java.lang.String)",
			"public static java.lang.String org.ohdsi.sql.StringUtils.replaceAll(java.lang.String,java.lang.String,java.lang.String)",
			"public static java.lang.String org.ohdsi.sql.StringUtils.replaceCharAt(java.lang.String,int,char)",
			"public static java.lang.String org.ohdsi.sql.StringUtils.replaceWithConcat(java.lang.String)",
			"public static java.lang.String[] org.ohdsi.sql.SqlRender.check(java.lang.String,java.lang.String[],java.lang.String[])",
			"public static java.lang.String[] org.ohdsi.sql.SqlSplit.splitSql(java.lang.String)",
			"public static java.lang.String[] org.ohdsi.sql.SqlTranslate.check(java.lang.String,java.lang.String)",
			"public static java.util.List org.ohdsi.sql.StringUtils.safeSplit(java.lang.String,char)",
			"public static java.util.List org.ohdsi.sql.StringUtils.splitAndKeep(java.lang.String,java.lang.String)",
			"public static java.util.List org.ohdsi.sql.StringUtils.tokenizeSql(java.lang.String)",
			"public static void org.ohdsi.sql.SqlTranslate.setReplacementPatterns(java.lang.String)");

	static final Class<?>[] CLASSES = { SqlTranslate.class, SqlRender.class, SqlSplit.class,
			BigQuerySparkTranslate.class, StringUtils.class };

	/**
	 * The public members of SqlRender 1.20.0's nested class {@code StringUtils.Token}, listed the
	 * same way (constructors, methods and fields by {@code toString()}), sorted.
	 */
	static final List<String> TOKEN_1_20_0 = Arrays.asList(
			"public boolean org.ohdsi.sql.StringUtils$Token.inQuotes",
			"public boolean org.ohdsi.sql.StringUtils$Token.isIdentifier()",
			"public int org.ohdsi.sql.StringUtils$Token.end",
			"public int org.ohdsi.sql.StringUtils$Token.start",
			"public java.lang.String org.ohdsi.sql.StringUtils$Token.text",
			"public org.ohdsi.sql.StringUtils$Token()",
			"public org.ohdsi.sql.StringUtils$Token(org.ohdsi.sql.StringUtils$Token)");

	@Test
	void publicStaticApiMatchesSqlRender() throws Exception {
		List<String> actual = new ArrayList<String>();
		for (Class<?> c : CLASSES) {
			for (Method m : c.getDeclaredMethods()) {
				int mod = m.getModifiers();
				if (Modifier.isPublic(mod) && Modifier.isStatic(mod))
					actual.add(m.toString() + (m.isAnnotationPresent(Deprecated.class) ? " @Deprecated" : ""));
			}
			for (Field f : c.getDeclaredFields()) {
				int mod = f.getModifiers();
				if (Modifier.isPublic(mod) && Modifier.isStatic(mod))
					actual.add(f.toString() + " = " + f.get(null));
			}
		}
		Collections.sort(actual);
		assertEquals(String.join("\n", SQLRENDER_1_20_0), String.join("\n", actual));
	}

	@Test
	void publicNestedTypesMatchSqlRender() {
		List<String> nested = new ArrayList<String>();
		for (Class<?> c : CLASSES)
			for (Class<?> n : c.getDeclaredClasses())
				if (Modifier.isPublic(n.getModifiers()))
					nested.add(Modifier.toString(n.getModifiers()) + " " + n.getName());
		assertEquals(Arrays.asList("public static org.ohdsi.sql.StringUtils$Token"), nested);

		List<String> members = new ArrayList<String>();
		for (Constructor<?> k : StringUtils.Token.class.getDeclaredConstructors())
			if (Modifier.isPublic(k.getModifiers()))
				members.add(k.toString());
		for (Method m : StringUtils.Token.class.getDeclaredMethods())
			if (Modifier.isPublic(m.getModifiers()))
				members.add(m.toString());
		for (Field f : StringUtils.Token.class.getDeclaredFields())
			if (Modifier.isPublic(f.getModifiers()))
				members.add(f.toString());
		Collections.sort(members);
		assertEquals(String.join("\n", TOKEN_1_20_0), String.join("\n", members));
	}

	@Test
	void classesArePublic() {
		for (Class<?> c : CLASSES)
			assertEquals(Modifier.PUBLIC, c.getModifiers() & Modifier.PUBLIC, c.getName());
	}
}
