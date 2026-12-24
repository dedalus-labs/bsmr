def _copy_impl(ctx: AnalysisContext) -> list[Provider]:
    """Copy declared bytes with a real local command eligible for cache publication."""
    output = ctx.actions.declare_output("copy.txt")
    ctx.actions.run(
        ["/bin/cp", ctx.attrs.src, output.as_output()],
        category = "copy",
        local_only = True,
        allow_cache_upload = True,
    )
    return [DefaultInfo(default_output = output)]

copy = rule(impl = _copy_impl, attrs = {"src": attrs.source()})

def _rewrite_impl(ctx: AnalysisContext) -> list[Provider]:
    """Retain a directory while updating one file after a source change."""
    output = ctx.actions.declare_output("tree", dir = True, has_content_based_path = False)
    ctx.actions.run(
        ["sh", ctx.attrs.script, output.as_output(), ctx.attrs.src, ctx.attrs.sibling],
        category = "rewrite",
        no_outputs_cleanup = ctx.attrs.incremental,
        allow_local_cache_upload = True,
    )
    return [DefaultInfo(default_output = output)]

rewrite = rule(impl = _rewrite_impl, attrs = {
    "incremental": attrs.bool(default = read_config("test", "incremental", "true") == "true"),
    "script": attrs.source(),
    "src": attrs.source(),
    "sibling": attrs.string(),
})
