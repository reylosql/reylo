select v.id, k.id as k from v join k on k.latin = v.ci where v.id = :id
