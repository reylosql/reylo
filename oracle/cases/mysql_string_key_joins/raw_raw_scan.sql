select v.id, k.id as k from v join k ignore index (raw) on k.raw = v.raw where v.id = :id
