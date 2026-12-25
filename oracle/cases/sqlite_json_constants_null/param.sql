-- A parameter is no NULL the statement writes.
select json_object('a', cast(? as integer), 'b', case when id = 1 then null else cast(? as text) end, 'none', null) as doc from payment
