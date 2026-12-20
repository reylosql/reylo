select n::deep_32 as resolved, n::deep_33 as past, doc::deep_32 as doc_resolved, doc::deep_33 as doc_past, array[n]::_deep_32 as items from readings
