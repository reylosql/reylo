select doc->'$.empty' as blank, doc->>'$.empty' as blank_text, doc->'$.label' as label, doc->>'$.label' as label_text, doc->'$.item' as item, doc->'$.item.sku' as sku from tickets
