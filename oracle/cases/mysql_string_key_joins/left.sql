select v.id, k.id as k from v left join k on k.ci = v.ci where v.id = :id
