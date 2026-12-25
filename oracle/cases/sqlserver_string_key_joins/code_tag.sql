select v.id, k.id as k from v join k on k.code = v.tag where v.id = :id
