---
title: Home
---
{{ import "card" as c; c::card("alone") }}

Inline {{ import "card" as c; c::card("mid") }} text and {{ raw("<b>page</b>") }} and {{ "<escaped>" }}.

{{ import "card" as c; [c::card("one"), "<", c::note("two")] }}

# Heading {{ import "card" as c; c::note("h") }}
