select v.id, k.id as k from v join k on k.ci = v.body where v.id = :id
