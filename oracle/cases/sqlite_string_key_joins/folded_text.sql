select v.id, k.id as k from v join k on k.folded = v.exact where v.id = :id
