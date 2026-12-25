select v.id, k.id as k from v join k on k.wide = v.wide where v.id = :id
