select v.id, k.id as k from v join k on k.folded = v.folded where v.id = :id
