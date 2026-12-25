select v.id, k.id as k from v join k on k.kind = v.kind where v.id = :id
