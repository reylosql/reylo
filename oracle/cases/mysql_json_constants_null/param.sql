-- A parameter is no NULL the statement writes.
select json_object('a', cast(? as signed), 'b', case when id = 1 then null else cast(? as char) end, 'none', null) as doc from payment
