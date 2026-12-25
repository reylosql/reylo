select v.id, k.id as k from v join k on k.data = v.raw where v.id = :id
