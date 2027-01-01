with last as (select max(id) as id from plain) update orders set details = :details where id in (select id from last)
