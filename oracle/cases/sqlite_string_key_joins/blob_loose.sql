select v.id, k.id as k from v join k on k.raw = v.loose where v.id = :id
