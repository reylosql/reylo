select v.id, k.id as k from v join k ignore index (ci) on k.ci = v.raw where v.id = :id
