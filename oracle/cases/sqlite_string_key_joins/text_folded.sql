select v.id, k.id as k from v join k on k.exact = v.folded where v.id = :id
