select v.id, count(*) as n from v join k on k.ci = v.ci where v.id = :id group by v.id
