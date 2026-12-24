select json_object('ended', coalesce(ended, 0), 'price', price, 'half', price / 2) as doc from stays
