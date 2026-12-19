<route lang="json">
{ "path": "/connection/personal" }
</route>

<template><span /></template>
<script setup lang="ts">
import { definePage } from 'vue-router/experimental'
definePage({ redirect: { path: '/services', query: { tab: 'connections' } } })
</script>
