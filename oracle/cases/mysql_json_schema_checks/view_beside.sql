select v.doc, v.state, t.doc as own, t.state as own_state, t.doc->'$' as whole from swapped v join swaps t on t.id = v.id
