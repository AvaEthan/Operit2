package app.operit;

import org.junit.Rule;
import org.junit.Test;
import org.junit.rules.TemporaryFolder;
import java.io.*;
import java.nio.file.Files;
import java.util.zip.ZipFile;
import static org.junit.Assert.*;

public class DiagnosticVolumesTest {
    @Rule public TemporaryFolder tmp = new TemporaryFolder();

    private static long inode(File file, FileInputStream stream) throws IOException {
        return (Long) Files.getAttribute(file.toPath(), "unix:ino");
    }

    @Test public void snapshotSurvivesRenameAndAppend() throws Exception {
        File shared = tmp.newFolder(), runtime = tmp.newFolder(), zip = tmp.newFile();
        File log = new File(shared, "operit.log");
        Files.writeString(log.toPath(), "before");
        Files.writeString(new File(shared, "operit.log.15").toPath(), "oldest");
        Files.writeString(new File(shared, "client.log").toPath(), "unrelated");
        Files.writeString(new File(runtime, "client.log.3").toPath(), "client");
        Files.writeString(new File(runtime, "toolpkg.log.1").toPath(), "package");
        Files.writeString(new File(runtime, "operit.log.manual.bak").toPath(), "unrelated");
        Files.createSymbolicLink(new File(runtime, "operit.log.5").toPath(), log.toPath());
        try (DiagnosticVolumes archive = new DiagnosticVolumes()) {
            archive.capture(shared, true, DiagnosticVolumesTest::inode);
            archive.capture(runtime, false, DiagnosticVolumesTest::inode);
            Files.writeString(log.toPath(), "later", java.nio.file.StandardOpenOption.APPEND);
            assertTrue(log.renameTo(new File(shared, "operit.log.1")));
            Files.writeString(log.toPath(), "replacement");
            assertFalse(archive.write(zip));
        }
        try (ZipFile content = new ZipFile(zip)) {
            assertEquals(5, content.size());
            assertEquals("before", new String(content.getInputStream(content.getEntry("public/operit.log")).readAllBytes()));
            assertNotNull(content.getEntry("runtime/toolpkg.log.1"));
            assertNotNull(content.getEntry("runtime/client.log.3"));
            assertNotNull(content.getEntry("public/operit.log.15"));
            assertNotNull(content.getEntry("manifest.txt"));
        }
    }

    @Test public void streamsLargerThanHeap() throws Exception {
        File dir = tmp.newFolder(), zip = tmp.newFile();
        long size = 96L * 1024 * 1024;
        try (RandomAccessFile file = new RandomAccessFile(new File(dir, "operit.log"), "rw")) {
            file.setLength(size);
        }
        try (DiagnosticVolumes archive = new DiagnosticVolumes()) {
            archive.capture(dir, true, DiagnosticVolumesTest::inode);
            assertTrue(archive.write(zip));
        }
        try (ZipFile content = new ZipFile(zip)) {
            assertEquals(size, content.getEntry("public/operit.log").getSize());
        }
    }

    @Test public void inaccessiblePublicDirectoryKeepsPrivateLogs() throws Exception {
        File runtime = tmp.newFolder(), zip = tmp.newFile();
        Files.writeString(new File(runtime, "operit.log").toPath(), "private");
        Files.writeString(new File(runtime, "client.log").toPath(), "client");
        try (DiagnosticVolumes archive = new DiagnosticVolumes()) {
            archive.capture(tmp.newFile(), true, DiagnosticVolumesTest::inode);
            archive.capture(runtime, false, DiagnosticVolumesTest::inode);
            assertTrue(archive.write(zip));
        }
        try (ZipFile content = new ZipFile(zip)) {
            assertNotNull(content.getEntry("runtime/operit.log"));
            String manifest = new String(content.getInputStream(content.getEntry("manifest.txt")).readAllBytes());
            assertTrue(manifest.contains("WARNING: public unavailable"));
        }
    }

    @Test public void truncationCannotReportSuccess() throws Exception {
        File dir = tmp.newFolder(), log = new File(dir, "operit.log");
        Files.writeString(log.toPath(), "test");
        try (DiagnosticVolumes archive = new DiagnosticVolumes()) {
            archive.capture(dir, true, DiagnosticVolumesTest::inode);
            Files.writeString(log.toPath(), "");
            assertThrows(EOFException.class, () -> archive.write(tmp.newFile()));
        }
    }

    @Test public void retriesIfGenerationChangesDuringCapture() throws Exception {
        File dir = tmp.newFolder(), zip = tmp.newFile();
        File log = new File(dir, "operit.log");
        Files.writeString(log.toPath(), "old");
        boolean[] rotated = {false};
        try (DiagnosticVolumes archive = new DiagnosticVolumes()) {
            archive.capture(dir, true, (file, stream) -> {
                long id = inode(file, stream);
                if (!rotated[0]) {
                    rotated[0] = true;
                    Files.move(log.toPath(), new File(dir, "operit.log.1").toPath());
                    Files.writeString(log.toPath(), "new");
                }
                return id;
            });
            archive.write(zip);
        }
        try (ZipFile content = new ZipFile(zip)) {
            assertEquals("old", new String(content.getInputStream(content.getEntry("public/operit.log.1")).readAllBytes()));
            assertEquals("new", new String(content.getInputStream(content.getEntry("public/operit.log")).readAllBytes()));
        }
    }

    @Test public void clientKeepsFifteenPreviousGenerations() throws Exception {
        File dir = tmp.newFolder();
        for (int n = 1; n <= 17; n++) {
            try (RandomAccessFile log = new RandomAccessFile(new File(dir, "client.log"), "rw")) {
                log.setLength(DiagnosticVolumes.CLIENT_LIMIT + n);
            }
            assertEquals(0, DiagnosticVolumes.prepareClient(dir, false));
            assertTrue(new File(dir, "client.log").isFile());
            assertEquals(0, new File(dir, "client.log").length());
        }
        for (int n = 1; n <= 15; n++) {
            assertEquals(DiagnosticVolumes.CLIENT_LIMIT + 18 - n, new File(dir, "client.log." + n).length());
        }
        assertFalse(new File(dir, "client.log.16").exists());
        DiagnosticVolumes.prepareClient(dir, true);
        assertArrayEquals(new String[]{"client.log"}, dir.list());
    }
}
