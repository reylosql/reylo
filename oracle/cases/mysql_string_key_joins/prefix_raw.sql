select v.id, k.id as k from v join k on k.part = v.raw where v.id = :id
