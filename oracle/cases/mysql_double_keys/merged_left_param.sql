select r.id from one o left join (select id from large where v = :v) r on true where o.id = 1
