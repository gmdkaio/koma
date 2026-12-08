package dev.koma.app.ui

import android.app.Application
import android.content.Intent
import android.content.IntentSender
import android.net.Uri
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import coil3.ImageLoader
import dev.koma.app.data.ActiveTab
import dev.koma.app.data.AuthManager
import dev.koma.app.data.CatalogCache
import dev.koma.app.data.DriveChannel
import dev.koma.app.data.DriveImage
import dev.koma.app.data.DriveRepository
import dev.koma.app.data.DriveTransferFile
import dev.koma.app.data.FileBucket
import dev.koma.app.data.KomaImageLoader
import dev.koma.app.data.KomaTheme
import dev.koma.app.data.MediaExport
import dev.koma.app.data.SignInOutcome
import dev.koma.app.data.SortOrder
import dev.koma.app.widget.KomaWidgets
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import okhttp3.OkHttpClient
import java.util.concurrent.TimeUnit

data class KomaUiState(
    val isSignedIn: Boolean = false,
    val isSyncing: Boolean = false,
    val pendingAuthResolution: IntentSender? = null,
    val busyMessage: String? = null,
    val toastMessage: String? = null,
    val theme: KomaTheme = KomaTheme.OBSIDIAN,
    val channelsCollapsed: Boolean = false,
    val activeTab: ActiveTab = ActiveTab.Home,
    val sortOrder: SortOrder = SortOrder.NEWEST,
    val rootFolderId: String? = null,
    val throwawayFolderId: String? = null,
    val filesFolderId: String? = null,
    val channels: List<DriveChannel> = emptyList(),
    val allImages: List<DriveImage> = emptyList(),
    val transferFiles: List<DriveTransferFile> = emptyList(),
    val selectedIds: Set<String> = emptySet(),
    val viewerIndex: Int? = null,
    val pendingShareUris: List<Uri> = emptyList(),
    val pendingMoveIds: List<String> = emptyList(),
    val pendingDeleteIds: List<String> = emptyList(),
    val showCreateChannel: Boolean = false,
    val autoSaveChannelIds: Set<String> = emptySet(),
    val pendingWidgetUpload: Boolean = false,
) {
    val throwawayFiles: List<DriveTransferFile>
        get() = transferFiles.filter { it.bucket == FileBucket.THROWAWAY }

    val savedFiles: List<DriveTransferFile>
        get() = transferFiles.filter { it.bucket == FileBucket.FILES }

    val visibleImages: List<DriveImage>
        get() {
            val filtered = when (activeTab) {
                ActiveTab.Home -> allImages
                ActiveTab.Throwaway, ActiveTab.Files -> emptyList()
                is ActiveTab.Channel -> allImages.filter { it.channelId == activeTab.id }
            }
            return when (sortOrder) {
                SortOrder.NEWEST -> filtered.sortedByDescending { it.createdAtMillis }
                SortOrder.OLDEST -> filtered.sortedBy { it.createdAtMillis }
            }
        }

    val activeChannel: DriveChannel?
        get() = (activeTab as? ActiveTab.Channel)?.let { tab ->
            channels.firstOrNull { it.id == tab.id }
        }
}

class KomaViewModel(application: Application) : AndroidViewModel(application) {
    private val baseHttp = OkHttpClient.Builder()
        .connectTimeout(20, TimeUnit.SECONDS)
        .readTimeout(45, TimeUnit.SECONDS)
        .writeTimeout(60, TimeUnit.SECONDS)
        .build()

    val auth = AuthManager(application)
    private val repo = DriveRepository(application, baseHttp, auth)
    val imageLoader: ImageLoader = KomaImageLoader.get(application)

    private val autoSaveMutex = Mutex()
    private val recentTransferUploads = LinkedHashMap<String, DriveTransferFile>()

    private val _uiState = MutableStateFlow(
        KomaUiState(
            isSignedIn = auth.isSignedIn,
            theme = auth.loadTheme(),
            channelsCollapsed = auth.loadChannelsCollapsed(),
            autoSaveChannelIds = auth.loadAutoSaveChannels(),
        )
    )
    val uiState: StateFlow<KomaUiState> = _uiState.asStateFlow()

    init {
        if (auth.isSignedIn) {
            repo.loadCachedCatalog()?.let { cached ->
                applyCatalog(cached)
            }
            syncNow()
        }
    }

    fun startSignIn() {
        viewModelScope.launch {
            _uiState.update { it.copy(busyMessage = "Connecting to Google Drive...") }
            val result = auth.requestSignIn()
            _uiState.update { it.copy(busyMessage = null) }
            result.onSuccess { outcome ->
                when (outcome) {
                    SignInOutcome.SignedIn -> {
                        _uiState.update { it.copy(isSignedIn = true) }
                        toast("Connected to Google Drive")
                        syncNow()
                    }
                    is SignInOutcome.NeedsResolution -> {
                        _uiState.update { it.copy(pendingAuthResolution = outcome.intentSender) }
                    }
                }
            }.onFailure { err ->
                toast("Sign-in failed: ${err.message}")
            }
        }
    }

    fun clearPendingAuthResolution() {
        _uiState.update { it.copy(pendingAuthResolution = null) }
    }

    fun handleAuthActivityResult(resultCode: Int, data: Intent?) {
        _uiState.update { it.copy(pendingAuthResolution = null) }
        if (resultCode != android.app.Activity.RESULT_OK) {
            toast("Google sign-in canceled")
            return
        }
        auth.handleAuthorizationResult(data)
            .onSuccess {
                _uiState.update { it.copy(isSignedIn = true) }
                toast("Connected to Google Drive")
                syncNow()
            }
            .onFailure { err ->
                toast(err.message ?: "Google sign-in failed")
            }
    }

    fun handleIncomingShare(uris: List<Uri>) {
        if (uris.isEmpty()) return
        _uiState.update { it.copy(pendingShareUris = uris) }
        if (auth.isSignedIn && _uiState.value.channels.isEmpty()) {
            syncNow()
        }
    }

    fun handleIncomingTextShare(rawText: String) {
        val text = rawText.trim()
        if (text.isEmpty()) return
        if (!auth.isSignedIn) {
            toast("Sign in to Google Drive first")
            return
        }
        selectTab(ActiveTab.Throwaway)
        uploadThrowawayText(text)
    }

    fun openFromWidget(
        tab: String?,
        channelId: String?,
        imageId: String?,
        triggerUpload: Boolean,
    ) {
        val targetTab = when (tab) {
            "throwaway" -> ActiveTab.Throwaway
            "channel" -> if (!channelId.isNullOrBlank()) ActiveTab.Channel(channelId) else ActiveTab.Home
            else -> ActiveTab.Home
        }
        _uiState.update { st ->
            val resolvedTab = when (targetTab) {
                is ActiveTab.Channel -> if (st.channels.any { it.id == targetTab.id } || st.channels.isEmpty()) {
                    targetTab
                } else {
                    ActiveTab.Home
                }
                else -> targetTab
            }
            val nextState = st.copy(
                activeTab = resolvedTab,
                selectedIds = emptySet(),
                pendingWidgetUpload = triggerUpload,
            )
            val viewerIdx = if (!imageId.isNullOrBlank()) {
                nextState.visibleImages.indexOfFirst { it.id == imageId }.takeIf { it >= 0 }
            } else {
                null
            }
            nextState.copy(viewerIndex = viewerIdx)
        }
        if (targetTab == ActiveTab.Throwaway) {
            refreshTransfersOnly()
        }
    }

    fun consumePendingWidgetUpload() {
        _uiState.update { it.copy(pendingWidgetUpload = false) }
    }

    fun dismissIncomingShare() {
        _uiState.update { it.copy(pendingShareUris = emptyList()) }
    }

    fun reloadFromDiskCache() {
        if (!auth.isSignedIn) return
        val cached = repo.loadCachedCatalog() ?: return
        val current = _uiState.value
        if (cached.transferFiles != current.transferFiles || cached.images != current.allImages) {
            _uiState.update { st ->
                st.copy(
                    rootFolderId = cached.rootFolderId,
                    throwawayFolderId = cached.throwawayFolderId,
                    filesFolderId = cached.filesFolderId,
                    channels = cached.channels,
                    allImages = cached.images,
                    transferFiles = cached.transferFiles,
                )
            }
        }
    }

    fun syncNow() {
        if (!auth.isSignedIn || _uiState.value.isSyncing) return
        viewModelScope.launch {
            _uiState.update { it.copy(isSyncing = true) }
            runCatching { repo.syncCatalog() }
                .onSuccess { catalog ->
                    val mergedTransfers = mergeRecentTransfers(catalog.transferFiles)
                    val mergedCatalog = if (mergedTransfers != catalog.transferFiles) {
                        catalog.copy(transferFiles = mergedTransfers).also { repo.saveCachedCatalog(it) }
                    } else {
                        catalog
                    }
                    applyCatalog(mergedCatalog)
                    _uiState.update { it.copy(isSyncing = false) }
                    autoSaveEnabledChannels()
                }
                .onFailure { err ->
                    val stillSignedIn = auth.isSignedIn
                    _uiState.update {
                        it.copy(
                            isSyncing = false,
                            isSignedIn = stillSignedIn,
                        )
                    }
                    toast(err.message ?: "Sync failed")
                }
        }
    }

    fun setTheme(theme: KomaTheme) {
        auth.saveTheme(theme)
        _uiState.update { it.copy(theme = theme) }
        KomaWidgets.refreshAll(getApplication())
    }

    fun toggleChannelsCollapsed() {
        val collapsed = !_uiState.value.channelsCollapsed
        auth.saveChannelsCollapsed(collapsed)
        _uiState.update { it.copy(channelsCollapsed = collapsed) }
    }

    fun toggleChannelAutoSave(channel: DriveChannel) {
        val current = _uiState.value.autoSaveChannelIds
        val enable = channel.id !in current
        val next = if (enable) current + channel.id else current - channel.id
        auth.saveAutoSaveChannels(next)
        _uiState.update { it.copy(autoSaveChannelIds = next) }
        if (enable) {
            toast("Auto-saving #${channel.slug} to Pictures/koma/${channel.slug}")
            autoSaveEnabledChannels(onlyChannelId = channel.id)
        } else {
            toast("Stopped auto-saving #${channel.slug}")
        }
    }

    private fun autoSaveEnabledChannels(onlyChannelId: String? = null) {
        viewModelScope.launch(Dispatchers.IO) {
            autoSaveMutex.withLock {
                val state = _uiState.value
                val enabledIds = state.autoSaveChannelIds
                if (enabledIds.isEmpty()) return@withLock
                val targetChannels = state.channels.filter { ch ->
                    ch.id in enabledIds && (onlyChannelId == null || ch.id == onlyChannelId)
                }
                if (targetChannels.isEmpty()) return@withLock

                val savedIds = auth.loadAutoSavedImageIds().toMutableSet()
                val app = getApplication<Application>()
                var newlySaved = 0
                var dirty = false

                for (ch in targetChannels) {
                    val pending = state.allImages.filter { it.channelId == ch.id && it.id !in savedIds }
                    for (img in pending) {
                        if (MediaExport.imageExistsInGalleryFolder(app, ch.slug, img.filename)) {
                            savedIds.add(img.id)
                            dirty = true
                            continue
                        }
                        runCatching {
                            val file = repo.downloadOriginal(img)
                            val count = MediaExport.saveImagesToGallery(
                                context = app,
                                items = listOf(img to file),
                                subfolder = ch.slug,
                            )
                            if (count > 0) {
                                savedIds.add(img.id)
                                newlySaved++
                                dirty = true
                            }
                        }
                    }
                }
                if (dirty) {
                    auth.saveAutoSavedImageIds(savedIds)
                }
                if (newlySaved > 0) {
                    val dest = if (targetChannels.size == 1) {
                        "Pictures/koma/${targetChannels.first().slug}"
                    } else {
                        "Pictures/koma"
                    }
                    toast("Saved $newlySaved image(s) to $dest")
                }
            }
        }
    }

    fun selectTab(tab: ActiveTab) {
        _uiState.update {
            it.copy(
                activeTab = tab,
                selectedIds = emptySet(),
                viewerIndex = null,
            )
        }
    }

    fun toggleSortOrder() {
        _uiState.update {
            val next = if (it.sortOrder == SortOrder.NEWEST) SortOrder.OLDEST else SortOrder.NEWEST
            it.copy(sortOrder = next)
        }
    }

    fun toggleSelect(imageId: String) {
        _uiState.update { state ->
            val next = state.selectedIds.toMutableSet()
            if (!next.add(imageId)) next.remove(imageId)
            state.copy(selectedIds = next)
        }
    }

    fun addSelectedIds(ids: Collection<String>) {
        if (ids.isEmpty()) return
        _uiState.update { state ->
            val next = state.selectedIds + ids
            if (next.size == state.selectedIds.size) state else state.copy(selectedIds = next)
        }
    }

    fun selectAllVisible() {
        _uiState.update { state ->
            val allVisible = state.visibleImages.map { it.id }.toSet()
            val next = if (state.selectedIds.size == allVisible.size && allVisible.isNotEmpty()) {
                emptySet()
            } else {
                allVisible
            }
            state.copy(selectedIds = next)
        }
    }

    fun clearSelection() {
        _uiState.update { it.copy(selectedIds = emptySet()) }
    }

    fun openViewer(index: Int) {
        _uiState.update { it.copy(viewerIndex = index) }
    }

    fun closeViewer() {
        _uiState.update { it.copy(viewerIndex = null) }
    }

    fun setShowCreateChannel(show: Boolean) {
        _uiState.update { it.copy(showCreateChannel = show) }
    }

    fun createChannel(rawName: String, onCreated: ((DriveChannel) -> Unit)? = null) {
        viewModelScope.launch {
            _uiState.update { it.copy(showCreateChannel = false, busyMessage = "Creating channel...") }
            runCatching {
                val rootId = _uiState.value.rootFolderId ?: repo.syncCatalog().rootFolderId
                val ch = repo.createChannel(rootId, rawName)
                val updatedChannels = (_uiState.value.channels.filterNot { it.id == ch.id } + ch)
                    .sortedWith(compareByDescending<DriveChannel> { it.imageCount }.thenBy { it.slug })
                val nextCatalog = CatalogCache(
                    rootFolderId = rootId,
                    channels = updatedChannels,
                    images = _uiState.value.allImages,
                )
                repo.saveCachedCatalog(nextCatalog)
                Pair(nextCatalog, ch)
            }.onSuccess { (catalog, ch) ->
                applyCatalog(catalog)
                _uiState.update { it.copy(busyMessage = null) }
                toast("Created #${ch.slug}")
                onCreated?.invoke(ch)
            }.onFailure { err ->
                _uiState.update { it.copy(busyMessage = null) }
                toast(err.message ?: "Create channel failed")
            }
        }
    }

    fun uploadUrisToChannel(channel: DriveChannel, uris: List<Uri>) {
        if (uris.isEmpty()) return
        viewModelScope.launch {
            _uiState.update {
                it.copy(
                    pendingShareUris = emptyList(),
                    busyMessage = "Uploading ${uris.size} image(s) to #${channel.slug}...",
                )
            }
            val existingNames = _uiState.value.allImages
                .filter { it.channelId == channel.id }
                .map { it.filename }
            runCatching {
                repo.uploadImages(
                    channel = channel,
                    existingNames = existingNames,
                    uris = uris,
                    contentResolver = getApplication<Application>().contentResolver,
                )
            }.onSuccess { added ->
                val mergedImages = (added + _uiState.value.allImages)
                    .distinctBy { it.id }
                    .sortedByDescending { it.createdAtMillis }
                updateLocalCatalog(mergedImages)
                _uiState.update { it.copy(busyMessage = null) }
                toast("Uploaded ${added.size} image(s) to #${channel.slug}")
            }.onFailure { err ->
                _uiState.update { it.copy(busyMessage = null) }
                toast(err.message ?: "Upload failed")
            }
        }
    }

    fun requestMove(ids: List<String>) {
        if (ids.isEmpty()) return
        _uiState.update { it.copy(pendingMoveIds = ids) }
    }

    fun dismissMove() {
        _uiState.update { it.copy(pendingMoveIds = emptyList()) }
    }

    fun confirmMoveTo(targetChannel: DriveChannel) {
        val ids = _uiState.value.pendingMoveIds
        if (ids.isEmpty()) return
        val targets = _uiState.value.allImages.filter { it.id in ids }
        viewModelScope.launch {
            _uiState.update {
                it.copy(
                    pendingMoveIds = emptyList(),
                    busyMessage = "Moving ${targets.size} image(s)...",
                )
            }
            val existingNames = _uiState.value.allImages
                .filter { it.channelId == targetChannel.id }
                .map { it.filename }
            runCatching {
                repo.moveImages(targets, targetChannel, existingNames)
            }.onSuccess { moved ->
                val movedMap = moved.associateBy { it.id }
                val nextImages = _uiState.value.allImages.map { movedMap[it.id] ?: it }
                updateLocalCatalog(nextImages)
                _uiState.update {
                    it.copy(
                        busyMessage = null,
                        selectedIds = emptySet(),
                        viewerIndex = null,
                    )
                }
                toast("Moved ${moved.size} image(s) to #${targetChannel.slug}")
            }.onFailure { err ->
                _uiState.update { it.copy(busyMessage = null) }
                toast(err.message ?: "Move failed")
            }
        }
    }

    fun requestDelete(ids: List<String>) {
        if (ids.isEmpty()) return
        _uiState.update { it.copy(pendingDeleteIds = ids) }
    }

    fun dismissDelete() {
        _uiState.update { it.copy(pendingDeleteIds = emptyList()) }
    }

    fun confirmDelete() {
        val ids = _uiState.value.pendingDeleteIds
        if (ids.isEmpty()) return
        val targets = _uiState.value.allImages.filter { it.id in ids }
        viewModelScope.launch {
            _uiState.update {
                it.copy(
                    pendingDeleteIds = emptyList(),
                    busyMessage = "Deleting ${targets.size} image(s)...",
                )
            }
            runCatching {
                repo.deleteImages(targets)
            }.onSuccess {
                val idSet = ids.toSet()
                val remaining = _uiState.value.allImages.filterNot { it.id in idSet }
                updateLocalCatalog(remaining)
                _uiState.update { state ->
                    val nextViewer = state.viewerIndex?.let { idx ->
                        val nextCount = state.visibleImages.size
                        if (nextCount == 0) null else idx.coerceAtMost(nextCount - 1)
                    }
                    state.copy(
                        busyMessage = null,
                        selectedIds = emptySet(),
                        viewerIndex = nextViewer,
                    )
                }
                toast("Deleted ${targets.size} image(s)")
            }.onFailure { err ->
                _uiState.update { it.copy(busyMessage = null) }
                toast(err.message ?: "Delete failed")
            }
        }
    }

    fun shareImages(images: List<DriveImage>) {
        if (images.isEmpty()) return
        viewModelScope.launch {
            _uiState.update { it.copy(busyMessage = "Preparing ${images.size} image(s) to share...") }
            runCatching {
                images.map { img -> img to repo.downloadOriginal(img) }
            }.onSuccess { files ->
                _uiState.update { it.copy(busyMessage = null, selectedIds = emptySet()) }
                MediaExport.shareImages(getApplication(), files)
            }.onFailure { err ->
                _uiState.update { it.copy(busyMessage = null) }
                toast(err.message ?: "Share failed")
            }
        }
    }

    fun saveImagesToGallery(images: List<DriveImage>) {
        if (images.isEmpty()) return
        val enabledIds = _uiState.value.autoSaveChannelIds
        val singleSubfolder = images
            .map { it.channelId to it.channelSlug }
            .distinct()
            .singleOrNull()
            ?.takeIf { (cid, _) -> cid in enabledIds }
            ?.second
        viewModelScope.launch {
            _uiState.update { it.copy(busyMessage = "Saving ${images.size} image(s) to Gallery...") }
            runCatching {
                val files = images.map { img -> img to repo.downloadOriginal(img) }
                MediaExport.saveImagesToGallery(getApplication(), files, subfolder = singleSubfolder)
            }.onSuccess { savedCount ->
                _uiState.update { it.copy(busyMessage = null, selectedIds = emptySet()) }
                val dest = if (singleSubfolder != null) "Pictures/koma/$singleSubfolder" else "Pictures/koma"
                toast("Saved $savedCount image(s) to $dest")
            }.onFailure { err ->
                _uiState.update { it.copy(busyMessage = null) }
                toast(err.message ?: "Save failed")
            }
        }
    }

    fun uploadToBucket(bucket: FileBucket, uris: List<Uri>) {
        if (uris.isEmpty()) return
        viewModelScope.launch {
            _uiState.update {
                it.copy(
                    pendingShareUris = emptyList(),
                    busyMessage = "Uploading ${uris.size} file(s) to ${bucket.label}...",
                )
            }
            runCatching {
                val rootId = _uiState.value.rootFolderId ?: repo.syncCatalog().rootFolderId
                val existingFolderId = when (bucket) {
                    FileBucket.THROWAWAY -> _uiState.value.throwawayFolderId
                    FileBucket.FILES -> _uiState.value.filesFolderId
                }
                val folderId = existingFolderId ?: repo.ensureSpecialFolder(rootId, bucket)
                val added = repo.uploadTransferFiles(
                    folderId = folderId,
                    bucket = bucket,
                    uris = uris,
                    contentResolver = getApplication<Application>().contentResolver,
                )
                Triple(rootId, folderId, added)
            }.onSuccess { (rootId, folderId, added) ->
                synchronized(recentTransferUploads) {
                    added.forEach { recentTransferUploads[it.id] = it }
                }
                val diskTransfers = repo.loadCachedCatalog()?.transferFiles ?: _uiState.value.transferFiles
                val merged = (added + diskTransfers)
                    .distinctBy { it.id }
                    .sortedByDescending { it.createdAtMillis }
                _uiState.update { st ->
                    val nextThrowId = if (bucket == FileBucket.THROWAWAY) folderId else st.throwawayFolderId
                    val nextFilesId = if (bucket == FileBucket.FILES) folderId else st.filesFolderId
                    repo.saveCachedCatalog(
                        CatalogCache(
                            rootFolderId = rootId,
                            channels = st.channels,
                            images = st.allImages,
                            throwawayFolderId = nextThrowId,
                            filesFolderId = nextFilesId,
                            transferFiles = merged,
                        )
                    )
                    st.copy(
                        rootFolderId = rootId,
                        throwawayFolderId = nextThrowId,
                        filesFolderId = nextFilesId,
                        transferFiles = merged,
                        busyMessage = null,
                    )
                }
                toast("Uploaded ${added.size} file(s) to ${bucket.label}")
                if (bucket == FileBucket.THROWAWAY) {
                    KomaWidgets.refreshThrowaway(getApplication())
                }
            }.onFailure { err ->
                _uiState.update { it.copy(busyMessage = null) }
                toast(err.message ?: "Upload failed")
            }
        }
    }

    fun receiveTransferFile(file: DriveTransferFile, shareInsteadOfSave: Boolean) {
        val autoDelete = file.bucket == FileBucket.THROWAWAY
        viewModelScope.launch {
            _uiState.update { it.copy(busyMessage = "Downloading ${file.filename}...") }
            runCatching {
                val local = repo.downloadTransferFile(file)
                if (shareInsteadOfSave) {
                    MediaExport.shareTransferFile(getApplication(), file, local)
                } else {
                    val saved = MediaExport.saveFileToDownloads(getApplication(), file, local)
                    if (!saved) error("Could not save to Downloads/koma")
                }
                if (autoDelete) {
                    repo.deleteTransferFile(file.id)
                }
            }.onSuccess {
                if (autoDelete) {
                    removeLocalTransferFile(file.id)
                    toast(
                        if (shareInsteadOfSave) "Shared & cleared from Throwaway"
                        else "Saved to Downloads/koma & cleared from Throwaway"
                    )
                } else if (!shareInsteadOfSave) {
                    toast("Saved ${file.filename} to Downloads/koma")
                }
                _uiState.update { it.copy(busyMessage = null) }
            }.onFailure { err ->
                _uiState.update { it.copy(busyMessage = null) }
                toast(err.message ?: "Download failed")
            }
        }
    }

    fun refreshTransfersOnly() {
        val rootId = _uiState.value.rootFolderId ?: return
        if (!auth.isSignedIn || _uiState.value.isSyncing) return
        viewModelScope.launch {
            runCatching { repo.syncTransfersOnly(rootId) }
                .onSuccess { (throwId, filesId, transfers) ->
                    val mergedTransfers = mergeRecentTransfers(transfers)
                    val changed = mergedTransfers != _uiState.value.transferFiles
                    _uiState.update { st ->
                        if (changed || throwId != st.throwawayFolderId || filesId != st.filesFolderId) {
                            repo.saveCachedCatalog(
                                CatalogCache(
                                    rootFolderId = rootId,
                                    channels = st.channels,
                                    images = st.allImages,
                                    throwawayFolderId = throwId,
                                    filesFolderId = filesId,
                                    transferFiles = mergedTransfers,
                                )
                            )
                        }
                        st.copy(
                            throwawayFolderId = throwId,
                            filesFolderId = filesId,
                            transferFiles = mergedTransfers,
                        )
                    }
                    if (changed) {
                        KomaWidgets.refreshThrowaway(getApplication())
                    }
                }
        }
    }

    fun uploadThrowawayText(rawText: String) {
        val text = rawText.trim()
        if (text.isEmpty()) {
            toast("Nothing to send")
            return
        }
        viewModelScope.launch {
            _uiState.update { it.copy(busyMessage = "Sending text to Throwaway...") }
            runCatching {
                val rootId = _uiState.value.rootFolderId ?: repo.syncCatalog().rootFolderId
                val folderId = _uiState.value.throwawayFolderId
                    ?: repo.ensureSpecialFolder(rootId, FileBucket.THROWAWAY)
                val added = repo.uploadTransferText(folderId, text)
                Triple(rootId, folderId, added)
            }.onSuccess { (rootId, folderId, added) ->
                synchronized(recentTransferUploads) {
                    recentTransferUploads[added.id] = added
                }
                val diskTransfers = repo.loadCachedCatalog()?.transferFiles ?: _uiState.value.transferFiles
                val merged = (listOf(added) + diskTransfers)
                    .distinctBy { it.id }
                    .sortedByDescending { it.createdAtMillis }
                _uiState.update { st ->
                    repo.saveCachedCatalog(
                        CatalogCache(
                            rootFolderId = rootId,
                            channels = st.channels,
                            images = st.allImages,
                            throwawayFolderId = folderId,
                            filesFolderId = st.filesFolderId,
                            transferFiles = merged,
                        )
                    )
                    st.copy(
                        rootFolderId = rootId,
                        throwawayFolderId = folderId,
                        transferFiles = merged,
                        busyMessage = null,
                    )
                }
                toast("Sent text to Throwaway")
                KomaWidgets.refreshThrowaway(getApplication())
            }.onFailure { err ->
                _uiState.update { it.copy(busyMessage = null) }
                toast(err.message ?: "Text upload failed")
            }
        }
    }

    fun pasteClipboardToThrowaway() {
        val text = MediaExport.readTextFromClipboard(getApplication())
        if (text.isNullOrBlank()) {
            toast("Clipboard has no text")
            return
        }
        uploadThrowawayText(text)
    }

    fun copyTransferText(file: DriveTransferFile) {
        val inline = file.inlineText
        if (inline != null) {
            MediaExport.copyTextToClipboard(getApplication(), inline)
            toast("Copied to clipboard")
            return
        }
        viewModelScope.launch {
            _uiState.update { it.copy(busyMessage = "Copying text...") }
            runCatching { repo.downloadTransferText(file) }
                .onSuccess { text ->
                    MediaExport.copyTextToClipboard(getApplication(), text)
                    _uiState.update { it.copy(busyMessage = null) }
                    toast("Copied to clipboard")
                }
                .onFailure { err ->
                    _uiState.update { it.copy(busyMessage = null) }
                    toast(err.message ?: "Copy failed")
                }
        }
    }

    fun shareTransferText(file: DriveTransferFile) {
        val inline = file.inlineText
        if (inline != null) {
            MediaExport.shareText(getApplication(), inline)
            return
        }
        viewModelScope.launch {
            _uiState.update { it.copy(busyMessage = "Loading text...") }
            runCatching { repo.downloadTransferText(file) }
                .onSuccess { text ->
                    _uiState.update { it.copy(busyMessage = null) }
                    MediaExport.shareText(getApplication(), text)
                }
                .onFailure { err ->
                    _uiState.update { it.copy(busyMessage = null) }
                    toast(err.message ?: "Share failed")
                }
        }
    }

    fun deleteTransferFile(file: DriveTransferFile) {
        viewModelScope.launch {
            _uiState.update { it.copy(busyMessage = "Deleting ${file.filename}...") }
            runCatching { repo.deleteTransferFile(file.id) }
                .onSuccess {
                    removeLocalTransferFile(file.id)
                    _uiState.update { it.copy(busyMessage = null) }
                    toast("Deleted ${file.filename}")
                }
                .onFailure { err ->
                    _uiState.update { it.copy(busyMessage = null) }
                    toast(err.message ?: "Delete failed")
                }
        }
    }

    private fun mergeRecentTransfers(remote: List<DriveTransferFile>): List<DriveTransferFile> {
        val now = System.currentTimeMillis()
        val remoteIds = remote.map { it.id }.toSet()
        val extras = synchronized(recentTransferUploads) {
            val iter = recentTransferUploads.entries.iterator()
            val keep = ArrayList<DriveTransferFile>()
            while (iter.hasNext()) {
                val (id, file) = iter.next()
                if (id in remoteIds || (now - file.createdAtMillis) > 30_000L) {
                    iter.remove()
                } else {
                    keep.add(file)
                }
            }
            keep
        }
        if (extras.isEmpty()) return remote
        return (extras + remote).distinctBy { it.id }.sortedByDescending { it.createdAtMillis }
    }

    private fun removeLocalTransferFile(fileId: String) {
        synchronized(recentTransferUploads) {
            recentTransferUploads.remove(fileId)
        }
        _uiState.update { st ->
            val diskTransfers = repo.loadCachedCatalog()?.transferFiles ?: st.transferFiles
            val remaining = diskTransfers.filterNot { it.id == fileId }
            st.rootFolderId?.let { rootId ->
                repo.saveCachedCatalog(
                    CatalogCache(
                        rootFolderId = rootId,
                        channels = st.channels,
                        images = st.allImages,
                        throwawayFolderId = st.throwawayFolderId,
                        filesFolderId = st.filesFolderId,
                        transferFiles = remaining,
                    )
                )
            }
            st.copy(transferFiles = remaining)
        }
        KomaWidgets.refreshThrowaway(getApplication())
    }

    fun signOut() {
        auth.signOut()
        repo.clearCache()
        _uiState.update {
            it.copy(
                isSignedIn = false,
                isSyncing = false,
                rootFolderId = null,
                throwawayFolderId = null,
                filesFolderId = null,
                channels = emptyList(),
                allImages = emptyList(),
                transferFiles = emptyList(),
                selectedIds = emptySet(),
                viewerIndex = null,
                activeTab = ActiveTab.Home,
                autoSaveChannelIds = emptySet(),
            )
        }
        toast("Signed out")
        KomaWidgets.refreshAll(getApplication())
    }

    fun clearToast() {
        _uiState.update { it.copy(toastMessage = null) }
    }

    private fun toast(msg: String) {
        _uiState.update { it.copy(toastMessage = msg) }
    }

    private fun applyCatalog(catalog: CatalogCache) {
        _uiState.update { state ->
            val validTab = when (val tab = state.activeTab) {
                ActiveTab.Home, ActiveTab.Throwaway, ActiveTab.Files -> tab
                is ActiveTab.Channel -> if (catalog.channels.any { it.id == tab.id }) tab else ActiveTab.Home
            }
            state.copy(
                rootFolderId = catalog.rootFolderId,
                throwawayFolderId = catalog.throwawayFolderId,
                filesFolderId = catalog.filesFolderId,
                channels = catalog.channels,
                allImages = catalog.images,
                transferFiles = catalog.transferFiles,
                activeTab = validTab,
            )
        }
        KomaWidgets.refreshAll(getApplication())
    }

    private fun updateLocalCatalog(nextImages: List<DriveImage>) {
        val state = _uiState.value
        val counts = nextImages.groupingBy { it.channelId }.eachCount()
        val nextChannels = state.channels
            .map { it.copy(imageCount = counts[it.id] ?: 0) }
            .sortedWith(compareByDescending<DriveChannel> { it.imageCount }.thenBy { it.slug })
        val rootId = state.rootFolderId
        if (rootId != null) {
            repo.saveCachedCatalog(
                CatalogCache(
                    rootFolderId = rootId,
                    channels = nextChannels,
                    images = nextImages,
                    throwawayFolderId = state.throwawayFolderId,
                    filesFolderId = state.filesFolderId,
                    transferFiles = state.transferFiles,
                )
            )
        }
        _uiState.update {
            it.copy(
                channels = nextChannels,
                allImages = nextImages,
            )
        }
        KomaWidgets.refreshAll(getApplication())
    }
}
