package org.ohdsi.sql;

import static org.junit.jupiter.api.Assertions.assertEquals;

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
 * {@link Field#toString()} with the field's value), then sorted.
 */
class SignatureParityTest {
	static final List<String> SQLRENDER_1_20_0 = Arrays.asList(
			"public static int org.ohdsi.sql.SqlTranslate.MAX_TABLE_NAME_LENGTH = 63",
			"public static int org.ohdsi.sql.SqlTranslate.SESSION_ID_LENGTH = 8",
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
			"public static java.lang.String[] org.ohdsi.sql.SqlRender.check(java.lang.String,java.lang.String[],java.lang.String[])",
			"public static java.lang.String[] org.ohdsi.sql.SqlSplit.splitSql(java.lang.String)",
			"public static java.lang.String[] org.ohdsi.sql.SqlTranslate.check(java.lang.String,java.lang.String)",
			"public static void org.ohdsi.sql.SqlTranslate.setReplacementPatterns(java.lang.String)");

	@Test
	void publicStaticApiMatchesSqlRender() throws Exception {
		List<String> actual = new ArrayList<String>();
		for (Class<?> c : new Class<?>[] { SqlTranslate.class, SqlRender.class, SqlSplit.class }) {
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
	void classesArePublic() {
		for (Class<?> c : new Class<?>[] { SqlTranslate.class, SqlRender.class, SqlSplit.class })
			assertEquals(Modifier.PUBLIC, c.getModifiers() & Modifier.PUBLIC, c.getName());
	}
}
