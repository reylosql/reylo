select v.id, k.id as k from v join k on k.part = v.ci where v.id = :id
