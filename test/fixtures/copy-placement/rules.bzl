def _copies_impl(ctx: AnalysisContext) -> list[Provider]:
    """Copy either a source file or two dependency-ordered sibling outputs."""
    if ctx.attrs.src != None:
        output = ctx.actions.copy_file("nested/file", ctx.attrs.src, executable_bit_override = ctx.attrs.executable)
        return [DefaultInfo(default_output = output)]
    source = ctx.actions.write("source", "payload\n")
    sibling = ctx.actions.copy_file("file.bsmr-place", source)
    output = ctx.actions.copy_file("file", sibling)
    return [DefaultInfo(default_output = output, other_outputs = [sibling])]

copies = rule(impl = _copies_impl, attrs = {
    "src": attrs.option(attrs.source(allow_directory = True), default = None),
    "executable": attrs.option(attrs.bool(), default = None),
})
