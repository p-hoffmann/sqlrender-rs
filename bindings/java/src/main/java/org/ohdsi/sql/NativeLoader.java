package org.ohdsi.sql;

import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.util.Locale;

/**
 * Loads the {@code sqlrender_jni} native library.
 *
 * <p>If the system property {@value #PATH_PROPERTY} is set to a non-empty value, the library is
 * loaded from that file (for development). Otherwise the jar resource
 * {@code native/<os>-<arch>/<libname>} is extracted to a temporary file and loaded from there.
 */
final class NativeLoader {
	static final String PATH_PROPERTY = "sqlrender.native.path";
	static final String LIBRARY = "sqlrender_jni";

	private static boolean loaded = false;

	private NativeLoader() {
	}

	static synchronized void load() {
		if (loaded)
			return;
		String path = System.getProperty(PATH_PROPERTY);
		if (path != null && !path.isEmpty())
			System.load(new File(path).getAbsolutePath());
		else
			loadFromJar();
		loaded = true;
	}

	private static void loadFromJar() {
		String libName = System.mapLibraryName(LIBRARY);
		String resource = "native/" + os() + "-" + arch() + "/" + libName;
		InputStream in = NativeLoader.class.getClassLoader().getResourceAsStream(resource);
		if (in == null)
			throw new UnsatisfiedLinkError("No native library for this platform in the jar: " + resource
					+ " (os.name=" + System.getProperty("os.name") + ", os.arch=" + System.getProperty("os.arch")
					+ "). Set -D" + PATH_PROPERTY + " to the library's path.");
		try {
			Path dir = Files.createTempDirectory("sqlrender-rs");
			Path file = dir.resolve(libName);
			try {
				Files.copy(in, file, StandardCopyOption.REPLACE_EXISTING);
			} finally {
				in.close();
			}
			dir.toFile().deleteOnExit();
			file.toFile().deleteOnExit();
			System.load(file.toAbsolutePath().toString());
		} catch (IOException e) {
			UnsatisfiedLinkError error = new UnsatisfiedLinkError(
					"Could not extract " + resource + " to a temporary file: " + e.getMessage());
			error.initCause(e);
			throw error;
		}
	}

	static String os() {
		String name = System.getProperty("os.name", "").toLowerCase(Locale.ROOT);
		if (name.startsWith("linux"))
			return "linux";
		if (name.startsWith("mac") || name.startsWith("darwin"))
			return "macos";
		if (name.startsWith("windows"))
			return "windows";
		return name.replaceAll("[^a-z0-9]", "");
	}

	static String arch() {
		String arch = System.getProperty("os.arch", "").toLowerCase(Locale.ROOT);
		if (arch.equals("amd64") || arch.equals("x86_64") || arch.equals("x64"))
			return "x86_64";
		if (arch.equals("aarch64") || arch.equals("arm64"))
			return "aarch64";
		return arch.replaceAll("[^a-z0-9_]", "");
	}
}
