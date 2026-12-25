select v.id, k.id as k from v left join k on k.ci = v.bin where v.id = :id
