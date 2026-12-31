select id, home::text as home, json_build_object('open', open, 'seats', seats) as doc from places where open && :during and seats @> :seat::int order by id
