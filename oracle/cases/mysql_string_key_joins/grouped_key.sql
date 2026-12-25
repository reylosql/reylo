select v.id, g.n from v join (select ci, count(*) as n from v group by ci) g on g.ci = v.ci where v.id = :id
