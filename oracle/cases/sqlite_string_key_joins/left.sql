select v.id, k.id as k from v left join k on k.raw = v.raw where v.id = :id
