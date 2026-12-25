select v.id, k.id as k from v left join k on k.code = v.tag where v.id = :id
