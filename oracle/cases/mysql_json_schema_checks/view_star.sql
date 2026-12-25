select v.*, t.doc->'$' as whole from swapped v join swaps t on t.id = v.id
