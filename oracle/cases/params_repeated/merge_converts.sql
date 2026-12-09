merge into items t using (select 1 as id) v on t.id = v.id and t.price > :n when matched then update set quantity = :n
