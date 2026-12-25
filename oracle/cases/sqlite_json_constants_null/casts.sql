-- A cast is no constant, NULL's among them, and JSON's own null is any JSON.
select json_object('int', cast(null as integer), 'text', cast(null as text), 'null', json('null'), 'chosen', nullif(1, 1)) as others, json_object('nested', (null), 'signed', +null, 'collated', null collate nocase) as kept
