select p.id from payments p where exists (select 1 from (select 'x' as status) q where status = :s)
