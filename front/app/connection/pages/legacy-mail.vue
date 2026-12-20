<route lang="json">
{ "path": "/connection/mail" }
</route>

<template><span /></template>
<script setup lang="ts">
import { definePage } from 'vue-router/experimental'
definePage({ redirect: to => ({ path: '/mail', query: to.query, hash: to.hash }) })
</script>
