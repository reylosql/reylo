select v.id, k.id as k from v join k on k.fixed = v.fixed where v.id = :id
