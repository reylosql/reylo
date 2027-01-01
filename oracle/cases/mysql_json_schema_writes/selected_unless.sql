insert into orders (details, state) select cast(:details as json), 'new' from plain where not exists (select 1 from lists where id = :id)
