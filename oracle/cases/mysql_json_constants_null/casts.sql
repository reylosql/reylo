-- A cast is no constant, NULL's among them.
select json_object('int', cast(null as signed), 'text', cast(null as char), 'json', cast(null as json), 'null', cast('null' as json), 'chosen', nullif(1, 1)) as others, json_object('nested', (null)) as kept
