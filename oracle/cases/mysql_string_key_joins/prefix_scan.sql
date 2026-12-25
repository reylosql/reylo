select v.id, k.id as k from v join k ignore index (k_part) on k.part = v.ci where v.id = :id
