# Loaded by R in the ADE instead of the person's profile, which it loads first.
# Base R only. It leaves nothing in the global environment.
local({
  dir <- Sys.getenv("ADE_CONSOLE")
  # R processes that are started from here are ordinary ones.
  before <- Sys.getenv("ADE_PROFILE_BEFORE")
  Sys.unsetenv(c("ADE_CONSOLE", "ADE_PROFILE_BEFORE", "R_PROFILE_USER"))
  if (nzchar(before)) Sys.setenv(R_PROFILE_USER = before)
  own <- c(if (nzchar(before)) before, if (!nzchar(before)) c(".Rprofile", "~/.Rprofile"))
  own <- own[file.exists(own)][1]
  if (!is.na(own)) try(sys.source(own, envir = globalenv()))
  for (p in getOption("defaultPackages")) suppressWarnings(require(p, character.only = TRUE, quietly = TRUE))

  e <- new.env()
  door <- readLines(file.path(dir, "door"))
  mark_of <- function(name) sprintf("\033]777;ade;%s;%s\a", door[3], name)
  mark <- function(name) cat(mark_of(name))
  short <- function(x) {
    x <- trimws(gsub("[[:space:][:cntrl:]]+", " ", paste(utils::head(deparse(x), 3), collapse = " ")))
    if (nchar(x) > 60) paste0(substr(x, 1, 59), "\u2026") else x
  }

  # Messages: the wire format of nanomessage, a pair over TCP.
  con <- NULL
  frame <- function(body) {
    writeBin(c(writeBin(c(0L, length(body)), raw(), endian = "big"), body), con)
    flush(con)
  }
  quoted <- function(x) {
    x <- gsub("[[:cntrl:]]", " ", enc2utf8(as.character(x)))
    paste0("\"", gsub("([\\\\\"])", "\\\\\\1", x), "\"")
  }
  send <- function(kind, name, body = raw(), more = "") {
    if (is.null(con)) return(invisible())
    if (is.character(body)) body <- charToRaw(enc2utf8(paste(body, collapse = "\n")))
    head <- sprintf("{\"kind\":%s,\"name\":%s%s}\n", quoted(kind), quoted(name), more)
    tryCatch(frame(c(charToRaw(enc2utf8(head)), body)), error = function(x) con <<- NULL)
    invisible()
  }
  tryCatch({
    con <- socketConnection("127.0.0.1", as.integer(door[1]), open = "a+b", blocking = TRUE, timeout = 10)
    writeBin(as.raw(c(0, 0x53, 0x50, 0, 0, 0x10, 0, 0)), con)
    flush(con)
    stopifnot(length(readBin(con, "raw", 8L)) == 8L)
    frame(charToRaw(door[2]))
  }, error = function(x) {
    con <<- NULL
    cat("The panel cannot be reached; plots do not appear there.\n")
  })

  # Plots. What is on the page is recorded and drawn again for the panel.
  open_png <- function(file) {
    size <- tryCatch(scan(file.path(dir, "size"), quiet = TRUE), error = function(x) c(800, 560))
    grDevices::png(file, width = 2 * size[1], height = 2 * size[2], res = 192)
  }
  picture <- tempfile("ade", fileext = ".png")
  options(device = function(...) {
    open_png(tempfile("ade", fileext = ".png"))
    grDevices::dev.control("enable")
  })
  now <- NULL # what is being run
  page <- 0L
  title <- "plot"
  fresh <- FALSE # the page was begun by this command
  last <- NULL
  plots <- function() {
    if (grDevices::dev.cur() == 1) return(invisible())
    plot <- tryCatch(grDevices::recordPlot(), error = function(x) NULL)
    if (is.null(plot) || !length(plot[[1]])) return(invisible())
    # A setting alone changes nothing that is seen.
    seen <- Filter(function(x) !identical(tryCatch(x[[2]][[1]]$name, error = function(x) NULL), "C_par"), plot[[1]])
    if (identical(seen, last)) return(invisible())
    last <<- seen
    device <- grDevices::dev.cur()
    open_png(picture)
    drawn <- try(grDevices::replayPlot(plot), silent = TRUE)
    grDevices::dev.off()
    grDevices::dev.set(device)
    if (!inherits(drawn, "try-error") && file.exists(picture)) {
      send("plot", title, readBin(picture, "raw", file.size(picture)), sprintf(",\"page\":%d", page))
      unlink(picture)
    }
    invisible()
  }
  new_page <- function(name = NULL) {
    plots()
    page <<- page + 1L
    fresh <<- is.null(name)
    title <<- if (!is.null(name)) name else if (is.null(now)) short(sys.call(1)) else now
  }
  # A ggplot is found by its own title, if it has one.
  own_title <- function() {
    for (frame in sys.frames()) {
      x <- tryCatch(get0("x", frame, inherits = FALSE), error = function(x) NULL)
      if (inherits(x, "ggplot")) {
        name <- tryCatch(x$labels$title, error = function(x) NULL)
        return(if (is.character(name) && length(name) == 1 && nzchar(name)) substr(name, 1, 60))
      }
    }
  }
  setHook("before.plot.new", function(...) {
    # With several plots on one page, only the first one begins it.
    if (grDevices::dev.cur() == 1 || graphics::par("page")) new_page()
  })
  setHook("before.grid.newpage", function(...) new_page(own_title()))
  invisible(addTaskCallback(function(expr, ...) {
    if (fresh && !identical(expr[[1]], quote(.ade))) title <<- short(expr)
    fresh <<- FALSE
    plots()
    TRUE
  }, name = "ade"))

  # Tables, pages and help.
  e$View <- function(x, title) {
    if (missing(title)) title <- short(substitute(x))
    x <- as.data.frame(x)
    names <- attr(x, "row.names")
    file <- tempfile("ade")
    on.exit(unlink(file))
    top <- utils::head(x, 1000)
    if (is.character(names)) top <- cbind(` ` = rownames(top), top)
    utils::write.csv(top, file, row.names = FALSE, na = "", fileEncoding = "UTF-8")
    rows <- if (nrow(x) > 1000) sprintf("the first 1000 of %d rows", nrow(x)) else sprintf("%d rows", nrow(x))
    send("table", sprintf("%s (%s)", title, rows), readBin(file, "raw", file.size(file)))
  }
  text_of <- function(file) {
    text <- readChar(file, file.size(file), useBytes = TRUE)
    Encoding(text) <- "UTF-8"
    text
  }
  # The panel loads nothing, so scripts and styles go into the page.
  whole <- function(html, find) {
    tags <- "<script[^>]*\\ssrc=\"[^\"]+\"[^>]*>\\s*</script>|<link[^>]*\\shref=\"[^\"]+\"[^>]*>"
    at <- gregexpr(tags, html, perl = TRUE)
    regmatches(html, at) <- lapply(regmatches(html, at), function(found) vapply(found, function(tag) {
      name <- sub(".*\\s(?:src|href)=\"([^\"]+)\".*", "\\1", tag, perl = TRUE)
      text <- tryCatch(find(utils::URLdecode(name)), error = function(x) NULL)
      if (is.null(text)) return(tag)
      if (startsWith(tag, "<link")) return(paste0("<style>", text, "</style>"))
      paste0("<script>", gsub("</script", "<\\/script", text, fixed = TRUE), "</script>")
    }, ""))
    html
  }
  options(viewer = function(url, ...) {
    if (!file.exists(url)) return(cat("Open", url, "\n"))
    find <- function(name) if (file.exists(f <- file.path(dirname(url), name))) text_of(f)
    send("html", if (is.null(now)) short(sys.call(1)) else now, whole(text_of(url), find))
  })
  options(help_type = "html", browser = function(url) {
    path <- sub("^https?://(127\\.0\\.0\\.1|localhost):[0-9]+", "", url)
    if (identical(path, url)) return(cat("Open", url, "\n"))
    get <- function(path) {
      page <- utils::getFromNamespace("httpd", "tools")(path, NULL)
      if (!is.null(page$file)) text_of(page$file) else page$payload
    }
    html <- tryCatch(whole(paste(get(path), collapse = "\n"), function(name) {
      if (startsWith(name, "/")) {
        found <- paste(get(name), collapse = "\n")
        # What is not there comes as a page that says so.
        if (startsWith(trimws(found), "<")) "" else found
      } else if (grepl("R\\.css$", name)) get("/doc/html/R.css")
    }), error = function(x) NULL)
    if (is.null(html)) return(cat("Open", url, "\n"))
    send("html", paste("Help:", sub("\\.html$", "", basename(path))), html)
  })

  # The agent's code, as if typed: each expression in turn, up to the first error.
  fail <- function(x) {
    call <- conditionCall(x)
    inner <- is.null(call) || identical(call[[1]], quote(eval)) || identical(call[[1]], quote(parse))
    where <- if (inner) "Error: " else paste0("Error in ", short(call), " : ")
    message(where, conditionMessage(x))
  }
  e$.ade <- function(n) {
    mark("start")
    how <- "stopped"
    on.exit({
      now <<- NULL
      send("done", n, more = sprintf(",\"how\":%s", quoted(how)))
    })
    how <- tryCatch({
      code <- readLines(file.path(dir, paste0(n, ".R")), warn = FALSE, encoding = "UTF-8")
      all <- parse(text = code, keep.source = TRUE, encoding = "UTF-8")
      for (i in seq_along(all)) {
        lines <- as.character(attr(all, "srcref")[[i]])
        cat(paste0(c("> ", rep("+ ", length(lines) - 1L)), lines), sep = "\n")
        now <<- short(all[[i]])
        value <- withVisible(eval(all[[i]], globalenv()))
        if (value$visible) if (isS4(value$value)) methods::show(value$value) else print(value$value)
        plots()
      }
      "ok"
    }, error = function(x) {
      fail(x)
      try(plots(), silent = TRUE)
      "error"
    })
    invisible()
  }
  attach(e, name = "ade", warn.conflicts = FALSE)

  # \001 and \002 tell the line editor that the mark takes no room.
  options(prompt = paste0("\001", mark_of("ready"), "\002", getOption("prompt")))
  options(continue = paste0("\001", mark_of("rest"), "\002", getOption("continue")))
  cat(R.version.string, "in", R.home(), "\n")
})
