select json_object('k', tag, 'pair', coalesce(json_array(id), case when count(*) > 1 then '[]' else '{}' end)) as doc from entries group by tag, id
