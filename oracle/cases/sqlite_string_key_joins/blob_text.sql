select v.id, k.id as k from v join k on k.raw = v.exact where v.id = :id
