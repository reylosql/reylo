select r.id from one o left join (select distinct id from cents where amount = 1e15) r on true where o.id = 1
