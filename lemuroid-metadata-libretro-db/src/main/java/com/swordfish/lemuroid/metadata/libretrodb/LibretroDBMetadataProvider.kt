package com.swordfish.lemuroid.metadata.libretrodb

import com.swordfish.lemuroid.common.kotlin.filterNullable
import com.swordfish.lemuroid.lib.library.GameSystem
import com.swordfish.lemuroid.lib.library.SystemID
import com.swordfish.lemuroid.lib.library.metadata.GameMetadata
import com.swordfish.lemuroid.lib.library.metadata.GameMetadataProvider
import com.swordfish.lemuroid.lib.storage.StorageFile
import com.swordfish.lemuroid.metadata.libretrodb.db.LibretroDBManager
import com.swordfish.lemuroid.metadata.libretrodb.db.LibretroDatabase
import com.swordfish.lemuroid.metadata.libretrodb.db.entity.LibretroRom
import timber.log.Timber
import java.util.Locale

class LibretroDBMetadataProvider(private val ovgdbManager: LibretroDBManager) :
    GameMetadataProvider {
    companion object {
        private val THUMB_REPLACE = Regex("[&*/:`<>?\\\\|]")

        private val ARCADE_BIOS_FILES =
            setOf(
                "pgm.zip",
                "neogeo.zip",
                "qsound.zip",
                "qsound_hle.zip",
                "skns.zip",
                "ym2608.zip",
                "namcoc69.zip",
                "namcoc70.zip",
                "namcoc75.zip",
                "decocass.zip",
                "isgsm.zip",
                "midssio.zip",
                "bubsys.zip",
                "cchip.zip",
            )

        private val SYSTEM_FOLDER_ALIASES: Map<String, List<String>> =
            mapOf(
                "fbneo" to listOf("fbneo", "pgm", "arcade", "fba", "cps", "neogeo", "街机", "三国"),
                "mame2003plus" to listOf("mame2003plus", "mame2003", "mame"),
                "psx" to listOf("psx", "ps1", "playstation"),
                "psp" to listOf("psp", "psp2000", "psp3000"),
                "md" to listOf("md", "genesis", "megadrive", "mega drive", "sega", "世嘉"),
                "nes" to listOf("nes", "fc", "famicom"),
                "snes" to listOf("snes", "sfc", "superfamicom"),
                "gba" to listOf("gba"),
                "gb" to listOf("gb", "gameboy"),
                "gbc" to listOf("gbc"),
                "nds" to listOf("nds"),
                "3ds" to listOf("3ds"),
                "n64" to listOf("n64"),
                "ps2" to listOf("ps2", "playstation2"),
                "ngc_wii" to listOf("ngc_wii", "ngc", "gamecube", "wii"),
            )

        private val ARCADE_FRIENDLY_NAMES: Map<String, String> =
            mapOf(
                "kov" to "三国战纪 (Knights of Valour)",
                "kov115" to "三国战纪 115",
                "kov117" to "三国战纪 117",
                "kov119" to "三国战纪 119 完美版",
                "kovplus" to "三国战纪 正宗PLUS",
                "kovplusa" to "三国战纪 正宗PLUS (Alt)",
                "kovsh" to "三国战纪 风云再起",
                "kovshp" to "三国战纪 风云再起 (增强版)",
                "kovshxas" to "三国战纪 乱世枭雄",
                "kovytzy" to "三国战纪 一统中原",
                "kov2" to "三国战纪2",
                "kov2p" to "三国战纪2 群雄争霸",
                "orlegend" to "西游释厄传",
                "orlegnde" to "西游释厄传 (加强版)",
                "olds" to "西游释厄传 Super",
                "oldsplus" to "西游释厄传 群魔乱舞",
                "martmast" to "形意拳 (Martial Masters)",
                "killbld" to "傲剑狂刀 (Killing Blade)",
                "killbldp" to "傲剑狂刀 Plus",
                "dodonpachi" to "怒首领蜂",
                "ddp2" to "怒首领蜂2 蜂暴",
                "kof97" to "拳皇97 (KOF '97)",
                "kof98" to "拳皇98 (KOF '98)",
                "kof2002" to "拳皇2002 (KOF 2002)",
                "mslug" to "合金弹头 (Metal Slug)",
                "mslug2" to "合金弹头2 (Metal Slug 2)",
                "mslugx" to "合金弹头X (Metal Slug X)",
                "mslug3" to "合金弹头3 (Metal Slug 3)",
                "dino" to "恐龙快打 (Cadillacs and Dinosaurs)",
                "punisher" to "惩罚者 (The Punisher)",
                "wof" to "吞食天地2 赤壁之战",
                "captcomm" to "名将 (Captain Commando)",
                "knights" to "圆桌骑士 (Knights of the Round)",
            )
    }

    private val sortedSystemIds: List<String> by lazy {
        SystemID.values()
            .map { it.dbname }
            .sortedByDescending { it.length }
    }

    override suspend fun retrieveMetadata(storageFile: StorageFile): GameMetadata? {
        if (ARCADE_BIOS_FILES.contains(storageFile.name.lowercase(Locale.US))) {
            Timber.d("Skipping arcade BIOS archive as game entry: ${storageFile.name}")
            return null
        }
        val db = ovgdbManager.dbInstance

        Timber.d("Looking metadata for file: $storageFile")

        val metadata =
            runCatching {
                findByCRC(storageFile, db)
                    ?: findBySerial(storageFile, db)
                    ?: findByFilename(db, storageFile)
                    ?: findByPathAndFilename(db, storageFile)
                    ?: findByUniqueExtension(storageFile)
                    ?: findByKnownSystem(storageFile)
                    ?: findByPathAndSupportedExtension(storageFile)
            }.getOrElse {
                Timber.e("Error in retrieving $storageFile metadata: $it... Skipping.")
                null
            }

        metadata?.let { Timber.d("Metadata retrieved for item: $it") }

        return metadata
    }

    private fun convertToGameMetadata(rom: LibretroRom): GameMetadata {
        val system = GameSystem.findById(rom.system!!)
        return GameMetadata(
            name = rom.name,
            romName = rom.romName,
            thumbnail = computeCoverUrl(system, rom.name),
            system = rom.system,
            developer = rom.developer,
        )
    }

    private suspend fun findByFilename(
        db: LibretroDatabase,
        file: StorageFile,
    ): GameMetadata? {
        return db.gameDao().findByFileName(file.name)
            .filterNullable { extractGameSystem(it).scanOptions.scanByFilename }
            ?.let { convertToGameMetadata(it) }
    }

    private suspend fun findByPathAndFilename(
        db: LibretroDatabase,
        file: StorageFile,
    ): GameMetadata? {
        return db.gameDao().findByFileName(file.name)
            .filterNullable { extractGameSystem(it).scanOptions.scanByPathAndFilename }
            .filterNullable { parentContainsSystem(file.path, extractGameSystem(it).id.dbname) }
            ?.let { convertToGameMetadata(it) }
    }

    private fun findByPathAndSupportedExtension(file: StorageFile): GameMetadata? {
        val system =
            sortedSystemIds
                .filter { parentContainsSystem(file.path, it) }
                .map { GameSystem.findById(it) }
                .filter { it.scanOptions.scanByPathAndSupportedExtensions }
                .firstOrNull { it.supportedExtensions.contains(file.extension) }

        return system?.let {
            val friendlyName =
                if (it.id == SystemID.FBNEO || it.id == SystemID.MAME2003PLUS) {
                    ARCADE_FRIENDLY_NAMES[file.extensionlessName.lowercase(Locale.US)]
                        ?: file.extensionlessName
                } else {
                    file.extensionlessName
                }
            GameMetadata(
                name = friendlyName,
                romName = file.name,
                thumbnail = null,
                system = it.id.dbname,
                developer = null,
            )
        }
    }

    private fun parentContainsSystem(
        parent: String?,
        dbname: String,
    ): Boolean {
        val lowerPath = parent?.lowercase(Locale.getDefault()) ?: return false
        val tokens = lowerPath.split('/', '\\', ':', '_', '-', ' ', '(', ')').filter { it.isNotBlank() }
        val aliases = SYSTEM_FOLDER_ALIASES[dbname] ?: listOf(dbname)
        return aliases.any { alias ->
            tokens.contains(alias) || (alias.length >= 4 && lowerPath.contains(alias))
        }
    }

    private suspend fun findByCRC(
        file: StorageFile,
        db: LibretroDatabase,
    ): GameMetadata? {
        if (file.crc == null || file.crc == "0") return null
        return file.crc?.let { crc32 -> db.gameDao().findByCRC(crc32) }
            ?.let { convertToGameMetadata(it) }
    }

    private suspend fun findBySerial(
        file: StorageFile,
        db: LibretroDatabase,
    ): GameMetadata? {
        if (file.serial == null) return null
        return db.gameDao().findBySerial(file.serial!!)
            ?.let { convertToGameMetadata(it) }
    }

    private fun findByKnownSystem(file: StorageFile): GameMetadata? {
        if (file.systemID == null) return null

        return GameMetadata(
            name = file.extensionlessName,
            romName = file.name,
            thumbnail = null,
            system = file.systemID!!.dbname,
            developer = null,
        )
    }

    private fun findByUniqueExtension(file: StorageFile): GameMetadata? {
        val system = GameSystem.findByUniqueFileExtension(file.extension)

        if (system?.scanOptions?.scanByUniqueExtension == false) {
            return null
        }

        val result =
            system?.let {
                GameMetadata(
                    name = file.extensionlessName,
                    romName = file.name,
                    thumbnail = null,
                    system = it.id.dbname,
                    developer = null,
                )
            }

        return result
    }

    private fun extractGameSystem(rom: LibretroRom): GameSystem {
        return GameSystem.findById(rom.system!!)
    }

    private fun computeCoverUrl(
        system: GameSystem,
        name: String?,
    ): String? {
        var systemName = system.libretroFullName

        // Specific mame version don't have any thumbnails in Libretro database
        if (system.id == SystemID.MAME2003PLUS) {
            systemName = "MAME"
        }

        if (name == null) {
            return null
        }

        val imageType = "Named_Boxarts"

        val thumbGameName = name.replace(THUMB_REPLACE, "_")

        return "http://thumbnails.libretro.com/$systemName/$imageType/$thumbGameName.png"
    }
}
