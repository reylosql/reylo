select doc->'$.kind' as kind, extra->>'$.kind' as moved from swapped
