---
title: Home
tags: [a, b]
---
# {{ page.title }} by {{ site.params.author }}

{% let shown = page.tags.len(); %}
Tags: {{ shown }}

{{ import "card" as c; c::card("About", "/about/") }}

`{{ not code }}`
