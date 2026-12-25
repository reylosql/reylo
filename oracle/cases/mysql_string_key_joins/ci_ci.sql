select v.id, k.id as k from v join k on k.ci = v.ci where v.id = :id
