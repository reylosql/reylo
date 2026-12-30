select u.g, u.h, json_object('g', u.g, 'h', u.h) as o from (select loc as g, loc as h from places union all select loc, shape from places) u
