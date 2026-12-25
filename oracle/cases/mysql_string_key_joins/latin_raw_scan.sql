select v.id, k.id as k from v join k ignore index (latin) on k.latin = v.raw where v.id = :id
