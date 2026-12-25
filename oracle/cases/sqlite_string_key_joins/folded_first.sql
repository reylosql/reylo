select v.id, k.id as k from v join k on v.folded = k.exact where v.id = :id
