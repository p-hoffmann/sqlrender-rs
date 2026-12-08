package org.ohdsi.sql;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.File;
import java.net.JarURLConnection;
import java.net.URL;

import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.condition.EnabledIfSystemProperty;

/**
 * Runs when the tests run against a built jar ({@code -Dsqlrender.jar=<jar>}, the pom's
 * {@code jar-under-test} profile): the classes and this platform's native library come from that
 * jar, through NativeLoader's extraction route.
 */
@EnabledIfSystemProperty(named = "sqlrender.jar", matches = ".+")
class BundledLibraryTest {

	@Test
	void classesAndNativeLibraryComeFromTheJar() throws Exception {
		File jar = new File(System.getProperty("sqlrender.jar")).getCanonicalFile();
		assertTrue(jar.isFile(), "no jar " + jar);
		assertEquals("", System.getProperty(NativeLoader.PATH_PROPERTY, ""),
				NativeLoader.PATH_PROPERTY + " must be empty, so the library is extracted from the jar");

		File classes = new File(NativeLoader.class.getProtectionDomain().getCodeSource().getLocation().toURI())
				.getCanonicalFile();
		assertEquals(jar, classes, "NativeLoader's class comes from");

		String resource = NativeLoader.resource(System.getProperty("os.name"), System.getProperty("os.arch"));
		URL url = NativeLoader.class.getClassLoader().getResource(resource);
		assertNotNull(url, resource + " is not in " + jar);
		assertEquals("jar", url.getProtocol(), resource + " comes from " + url);
		URL jarUrl = ((JarURLConnection) url.openConnection()).getJarFileURL();
		assertEquals(jar, new File(jarUrl.toURI()).getCanonicalFile(), resource + " comes from " + url);

		// The library loads and works.
		assertEquals("SELECT 1;", SqlTranslate.translateSql("SELECT 1;", "postgresql"));
	}
}
