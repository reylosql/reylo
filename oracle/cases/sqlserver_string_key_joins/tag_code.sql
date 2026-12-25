select v.id, k.id as k from v join k on k.tag = v.code where v.id = :id
