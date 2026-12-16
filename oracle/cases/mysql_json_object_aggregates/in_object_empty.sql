select json_object('n', count(*), 'totals', json_objectagg(tag, cost)) as summary from empty_items
