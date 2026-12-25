select v.id, k.id as k from v join k on k.wide = v.thin where v.id = :id
