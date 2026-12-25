select v.id, k.id as k from v join k on k.pad = v.pad where v.id = :id
