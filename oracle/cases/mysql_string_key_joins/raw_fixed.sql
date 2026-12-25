select v.id, k.id as k from v join k on k.raw = v.fixed where v.id = :id
