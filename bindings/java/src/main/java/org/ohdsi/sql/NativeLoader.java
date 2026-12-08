package org.ohdsi.sql;

import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;
import java.util.Locale;

/**
 * Loads the {@code sqlrender_jni} native library.
 *
 * <p>If the system property {@value #PATH_PROPERTY} is set to a non-empty value, the library is
 * loaded from that file (for development). Otherwise the jar resource
 * {@code native/<os>-<arch>/<libname>} is extracted to a temporary file and loaded from there; the
 * jar carries the platforms in {@link #SUPPORTED}.
 */
final class NativeLoader {
	static final String PATH_PROPERTY = "sqlrender.native.path";
	static final String LIBRARY = "sqlrender_jni";
	/** The {@code <os>-<arch>} directories under {@code native/} in the released jar. */
	static final List<String> SUPPORTED = Collections
			.unmodifiableList(Arrays.asList("linux-x86_64", "linux-aarch64", "macos-aarch64", "windows-x86_64"));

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
			loadFromJar(NativeLoader.class.getClassLoader(), System.getProperty("os.name", ""),
					System.getProperty("os.arch", ""));
		loaded = true;
	}

	/** Extracts this platform's library from {@code loader}'s resources and loads it. */
	static void loadFromJar(ClassLoader loader, String osName, String osArch) {
		String resource = resource(osName, osArch);
		InputStream in = loader.getResourceAsStream(resource);
		if (in == null)
			throw new UnsatisfiedLinkError("The jar has no native library " + resource + " for "
					+ platformText(osName, osArch) + supportedText());
		Path file;
		Path dir;
		try {
			try {
				dir = Files.createTempDirectory("sqlrender-rs");
				file = dir.resolve(resource.substring(resource.lastIndexOf('/') + 1));
				Files.copy(in, file, StandardCopyOption.REPLACE_EXISTING);
			} finally {
				in.close();
			}
		} catch (IOException e) {
			UnsatisfiedLinkError error = new UnsatisfiedLinkError(
					"Could not extract " + resource + " to a temporary file: " + e.getMessage());
			error.initCause(e);
			throw error;
		}
		boolean windows = os(osName).equals("windows");
		if (windows) {
			// Windows cannot delete a loaded DLL; try again when the JVM exits.
			dir.toFile().deleteOnExit();
			file.toFile().deleteOnExit();
		}
		try {
			System.load(file.toAbsolutePath().toString());
		} finally {
			if (!windows) {
				// The loaded library stays mapped after its file is deleted.
				file.toFile().delete();
				dir.toFile().delete();
			}
		}
	}

	/**
	 * The jar resource holding the library for the platform with these {@code os.name} and
	 * {@code os.arch} values.
	 *
	 * @throws UnsatisfiedLinkError if the jar has no library for that platform
	 */
	static String resource(String osName, String osArch) {
		String os = os(osName);
		String platform = os + "-" + arch(osArch);
		if (!SUPPORTED.contains(platform))
			throw new UnsatisfiedLinkError("sqlrender-rs has no native library for " + platformText(osName, osArch)
					+ " (" + platform + ")" + supportedText());
		return "native/" + platform + "/" + libraryFileName(os);
	}

	private static String platformText(String osName, String osArch) {
		return "os.name=" + osName + ", os.arch=" + osArch;
	}

	private static String supportedText() {
		return ". The jar supports " + SUPPORTED + ". To use a library built for this platform, set -D"
				+ PATH_PROPERTY + " to its path.";
	}

	/** The library's file name on a normalised {@link #os(String)}. */
	static String libraryFileName(String os) {
		if (os.equals("windows"))
			return LIBRARY + ".dll";
		if (os.equals("macos"))
			return "lib" + LIBRARY + ".dylib";
		return "lib" + LIBRARY + ".so";
	}

	/** Normalises an {@code os.name} value: {@code linux}, {@code macos}, {@code windows} or other. */
	static String os(String osName) {
		String name = osName.toLowerCase(Locale.ROOT);
		if (name.startsWith("linux"))
			return "linux";
		if (name.startsWith("mac") || name.startsWith("darwin"))
			return "macos";
		if (name.startsWith("windows"))
			return "windows";
		return name.replaceAll("[^a-z0-9]", "");
	}

	/** Normalises an {@code os.arch} value: {@code x86_64}, {@code aarch64} or other. */
	static String arch(String osArch) {
		String arch = osArch.toLowerCase(Locale.ROOT);
		if (arch.equals("amd64") || arch.equals("x86_64") || arch.equals("x64"))
			return "x86_64";
		if (arch.equals("aarch64") || arch.equals("arm64"))
			return "aarch64";
		return arch.replaceAll("[^a-z0-9_]", "");
	}
}
