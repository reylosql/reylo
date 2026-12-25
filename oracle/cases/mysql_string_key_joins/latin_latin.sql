select v.id, k.id as k from v join k on k.latin = v.latin where v.id = :id
