package org.ohdsi.sql;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.net.URL;
import java.net.URLClassLoader;
import java.util.Arrays;

import org.junit.jupiter.api.Test;

/**
 * How {@link NativeLoader} maps {@code os.name} and {@code os.arch} to the jar resource. The inputs
 * are passed in, so no test changes the JVM's system properties.
 */
class NativeLoaderTest {

	@Test
	void osNamesAreNormalised() {
		assertEquals("linux", NativeLoader.os("Linux"));
		assertEquals("macos", NativeLoader.os("Mac OS X"));
		assertEquals("macos", NativeLoader.os("Darwin"));
		assertEquals("windows", NativeLoader.os("Windows 10"));
		assertEquals("windows", NativeLoader.os("Windows 11"));
		assertEquals("windows", NativeLoader.os("Windows Server 2022"));
		assertEquals("freebsd", NativeLoader.os("FreeBSD"));
		assertEquals("sunos", NativeLoader.os("SunOS"));
	}

	@Test
	void archNamesAreNormalised() {
		assertEquals("x86_64", NativeLoader.arch("amd64"));
		assertEquals("x86_64", NativeLoader.arch("x86_64"));
		assertEquals("x86_64", NativeLoader.arch("x64"));
		assertEquals("x86_64", NativeLoader.arch("X86_64"));
		assertEquals("aarch64", NativeLoader.arch("aarch64"));
		assertEquals("aarch64", NativeLoader.arch("arm64"));
		assertEquals("x86", NativeLoader.arch("x86"));
		assertEquals("ppc64le", NativeLoader.arch("ppc64le"));
	}

	@Test
	void supportedPlatformsMapToTheirResource() {
		assertEquals("native/linux-x86_64/libsqlrender_jni.so", NativeLoader.resource("Linux", "amd64"));
		assertEquals("native/linux-aarch64/libsqlrender_jni.so", NativeLoader.resource("Linux", "aarch64"));
		assertEquals("native/macos-aarch64/libsqlrender_jni.dylib", NativeLoader.resource("Mac OS X", "aarch64"));
		assertEquals("native/windows-x86_64/sqlrender_jni.dll", NativeLoader.resource("Windows 11", "amd64"));
		assertEquals(Arrays.asList("linux-x86_64", "linux-aarch64", "macos-aarch64", "windows-x86_64"),
				NativeLoader.SUPPORTED);
	}

	@Test
	void libraryFileNameMatchesThisJvm() {
		assertEquals(System.mapLibraryName(NativeLoader.LIBRARY),
				NativeLoader.libraryFileName(NativeLoader.os(System.getProperty("os.name"))));
	}

	static void assertNamesPlatform(UnsatisfiedLinkError e, String osName, String osArch) {
		String message = e.getMessage();
		assertTrue(message.contains("os.name=" + osName), message);
		assertTrue(message.contains("os.arch=" + osArch), message);
		for (String platform : NativeLoader.SUPPORTED)
			assertTrue(message.contains(platform), message);
		assertTrue(message.contains(NativeLoader.PATH_PROPERTY), message);
	}

	@Test
	void unsupportedPlatformsNameTheirOsArchAndTheSupportedList() {
		String[][] unsupported = { { "Mac OS X", "x86_64" }, { "Windows 11", "aarch64" }, { "FreeBSD", "amd64" },
				{ "Linux", "ppc64le" } };
		for (final String[] p : unsupported) {
			UnsatisfiedLinkError e = assertThrows(UnsatisfiedLinkError.class, () -> NativeLoader.resource(p[0], p[1]),
					p[0] + "/" + p[1]);
			assertNamesPlatform(e, p[0], p[1]);
		}
	}

	@Test
	void aMissingResourceNamesItsOsArchAndTheSupportedList() throws Exception {
		// A class loader with no resources: a jar without this platform's library.
		URLClassLoader empty = new URLClassLoader(new URL[0], null);
		try {
			UnsatisfiedLinkError e = assertThrows(UnsatisfiedLinkError.class,
					() -> NativeLoader.loadFromJar(empty, "Linux", "amd64"));
			assertNamesPlatform(e, "Linux", "amd64");
			assertTrue(e.getMessage().contains("native/linux-x86_64/libsqlrender_jni.so"), e.getMessage());
		} finally {
			empty.close();
		}
	}
}
