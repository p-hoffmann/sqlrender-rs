#' @keywords internal
"_PACKAGE"

#' @useDynLib SqlRenderRs, .registration = TRUE
#' @importFrom rlang abort inform warn
NULL

# Not exported, unlike in SqlRender:
# - sparkHandleInsert needs a live database connection.
# - launchSqlRenderDeveloper is a Shiny app.
# - supportsJava8 has no meaning without Java.
