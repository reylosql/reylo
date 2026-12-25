select v.id, k.id as k from v join k on k.guid = v.guid where v.id = :id
