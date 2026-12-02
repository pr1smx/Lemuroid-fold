package com.swordfish.lemuroid.lib.bios

import com.swordfish.lemuroid.common.files.safeDelete
import com.swordfish.lemuroid.common.kotlin.associateByNotNull
import com.swordfish.lemuroid.common.kotlin.writeToFile
import com.swordfish.lemuroid.lib.library.SystemCoreConfig
import com.swordfish.lemuroid.lib.library.SystemID
import com.swordfish.lemuroid.lib.library.db.entity.Game
import com.swordfish.lemuroid.lib.storage.DirectoriesManager
import com.swordfish.lemuroid.lib.storage.StorageFile
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import timber.log.Timber
import java.io.File
import java.io.InputStream

class BiosManager(private val directoriesManager: DirectoriesManager) {
    private val crcLookup = SUPPORTED_BIOS.associateByNotNull { it.externalCRC32 }
    private val nameLookup = SUPPORTED_BIOS.associateByNotNull { it.externalName }

    fun getMissingBiosFiles(
        coreConfig: SystemCoreConfig,
        game: Game,
    ): List<String> {
        val regionalBiosFiles = coreConfig.regionalBIOSFiles

        val gameLabels =
            Regex("\\([A-Za-z]+\\)")
                .findAll(game.title)
                .map { it.value.drop(1).dropLast(1) }
                .filter { it.isNotBlank() }
                .toSet()

        Timber.d("Found game labels: $gameLabels")

        val requiredRegionalFiles =
            gameLabels.intersect(regionalBiosFiles.keys)
                .ifEmpty { regionalBiosFiles.keys }
                .mapNotNull { regionalBiosFiles[it] }

        Timber.d("Required regional files for game: $requiredRegionalFiles")

        return (coreConfig.requiredBIOSFiles + requiredRegionalFiles)
            .filter { !File(directoriesManager.getSystemDirectory(), it).exists() }
    }

    fun deleteBiosBefore(timestampMs: Long) {
        Timber.i("Pruning old bios files")
        SUPPORTED_BIOS
            .map { File(directoriesManager.getSystemDirectory(), it.libretroFileName) }
            .filter { it.lastModified() < normalizeTimestamp(timestampMs) }
            .forEach {
                Timber.d("Pruning old bios file: ${it.path}")
                it.safeDelete()
            }
    }

    @Deprecated("Use the suspend variant")
    fun getBiosInfo(): BiosInfo {
        val bios =
            SUPPORTED_BIOS.groupBy {
                File(directoriesManager.getSystemDirectory(), it.libretroFileName).exists()
            }.withDefault { listOf() }

        return BiosInfo(bios.getValue(true), bios.getValue(false))
    }

    suspend fun getBiosInfoAsync(): BiosInfo =
        withContext(Dispatchers.IO) {
            getBiosInfo()
        }

    fun tryAddBiosAfter(
        storageFile: StorageFile,
        inputStream: InputStream,
        timestampMs: Long,
    ): Boolean {
        val bios = findByCRC(storageFile) ?: findByName(storageFile) ?: return false

        Timber.i("Importing bios file: $bios")

        val biosFile = File(directoriesManager.getSystemDirectory(), bios.libretroFileName)
        if (biosFile.exists() && biosFile.setLastModified(normalizeTimestamp(timestampMs))) {
            Timber.d("Bios file already present. Updated last modification date.")
        } else {
            Timber.d("Bios file not available. Copying new file.")
            inputStream.writeToFile(biosFile)
        }
        // Also mirror arcade BIOS (pgm.zip / neogeo.zip etc.) into system/fbneo/ for FBNeo lookup
        if (bios.systemID == SystemID.FBNEO) {
            runCatching {
                val fbneoDir = File(directoriesManager.getSystemDirectory(), "fbneo").apply { mkdirs() }
                val mirrorFile = File(fbneoDir, bios.libretroFileName)
                if (!mirrorFile.exists() || mirrorFile.length() != biosFile.length()) {
                    biosFile.copyTo(mirrorFile, overwrite = true)
                }
                mirrorFile.setLastModified(normalizeTimestamp(timestampMs))
            }
        }
        return true
    }

    private fun findByCRC(storageFile: StorageFile): Bios? {
        return crcLookup[storageFile.crc]
    }

    private fun findByName(storageFile: StorageFile): Bios? {
        val lowerName = storageFile.name.lowercase()
        return nameLookup[storageFile.name]
            ?: SUPPORTED_BIOS.firstOrNull {
                it.libretroFileName.equals(lowerName, ignoreCase = true) ||
                    it.externalName?.equals(lowerName, ignoreCase = true) == true
            }
    }

    private fun normalizeTimestamp(timestamp: Long) = (timestamp / 1000) * 1000

    data class BiosInfo(val detected: List<Bios>, val notDetected: List<Bios>)

    companion object {
        private val SUPPORTED_BIOS =
            listOf(
                Bios(
                    "scph101.bin",
                    "6E3735FF4C7DC899EE98981385F6F3D0",
                    "PS One 4.5 NTSC-U/C",
                    SystemID.PSX,
                    "171BDCEC",
                ),
                Bios(
                    "scph7001.bin",
                    "1E68C231D0896B7EADCAD1D7D8E76129",
                    "PS Original 4.1 NTSC-U/C",
                    SystemID.PSX,
                    "502224B6",
                ),
                Bios(
                    "scph5501.bin",
                    "490F666E1AFB15B7362B406ED1CEA246",
                    "PS Original 3.0 NTSC-U/C",
                    SystemID.PSX,
                    "8D8CB7E4",
                ),
                Bios(
                    "scph1001.bin",
                    "924E392ED05558FFDB115408C263DCCF",
                    "PS Original 2.2 NTSC-U/C",
                    SystemID.PSX,
                    "37157331",
                ),
                Bios(
                    "lynxboot.img",
                    "FCD403DB69F54290B51035D82F835E7B",
                    "Lynx Boot Image",
                    SystemID.LYNX,
                    "0D973C9D",
                ),
                Bios(
                    "bios_CD_E.bin",
                    "E66FA1DC5820D254611FDCDBA0662372",
                    "Sega CD E",
                    SystemID.SEGACD,
                    "529AC15A",
                ),
                Bios(
                    "bios_CD_J.bin",
                    "278A9397D192149E84E820AC621A8EDD",
                    "Sega CD J",
                    SystemID.SEGACD,
                    "9D2DA8F2",
                ),
                Bios(
                    "bios_CD_U.bin",
                    "2EFD74E3232FF260E371B99F84024F7F",
                    "Sega CD U",
                    SystemID.SEGACD,
                    "C6D10268",
                ),
                Bios(
                    "bios7.bin",
                    "DF692A80A5B1BC90728BC3DFC76CD948",
                    "Nintendo DS ARM7",
                    SystemID.NDS,
                    "1280F0D5",
                ),
                Bios(
                    "bios9.bin",
                    "A392174EB3E572FED6447E956BDE4B25",
                    "Nintendo DS ARM9",
                    SystemID.NDS,
                    "2AB23573",
                ),
                Bios(
                    "firmware.bin",
                    "E45033D9B0FA6B0DE071292BBA7C9D13",
                    "Nintendo DS Firmware",
                    SystemID.NDS,
                    "945F9DC9",
                    "nds_firmware.bin",
                ),
                Bios(
                    "pgm.zip",
                    "",
                    "IGS PGM Arcade BIOS (三国战纪/西游释厄传)",
                    SystemID.FBNEO,
                    null,
                    "pgm.zip",
                ),
                Bios(
                    "neogeo.zip",
                    "",
                    "SNK NeoGeo Arcade BIOS (拳皇/合金弹头)",
                    SystemID.FBNEO,
                    null,
                    "neogeo.zip",
                ),
                Bios(
                    "qsound.zip",
                    "",
                    "Capcom QSound BIOS (CPS1/CPS2)",
                    SystemID.FBNEO,
                    null,
                    "qsound.zip",
                ),
                Bios(
                    "qsound_hle.zip",
                    "",
                    "Capcom QSound HLE BIOS",
                    SystemID.FBNEO,
                    null,
                    "qsound_hle.zip",
                ),
                Bios(
                    "skns.zip",
                    "",
                    "Super Kaneko Nova System BIOS",
                    SystemID.FBNEO,
                    null,
                    "skns.zip",
                ),
                Bios(
                    "ym2608.zip",
                    "",
                    "YM2608 Audio BIOS",
                    SystemID.FBNEO,
                    null,
                    "ym2608.zip",
                ),
                Bios(
                    "scph5500.bin",
                    "",
                    "PS1 BIOS (Japan)",
                    SystemID.PSX,
                    null,
                    "scph5500.bin",
                ),
                Bios(
                    "scph5502.bin",
                    "",
                    "PS1 BIOS (Europe)",
                    SystemID.PSX,
                    null,
                    "scph5502.bin",
                ),
                Bios(
                    "psxonpsp660.bin",
                    "",
                    "PS1 BIOS (PSP Official 6.60)",
                    SystemID.PSX,
                    null,
                    "psxonpsp660.bin",
                ),
            )
    }
}
