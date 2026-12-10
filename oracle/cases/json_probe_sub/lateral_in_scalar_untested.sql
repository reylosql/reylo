select (select jsonb_build_object('y', o3.k, 'n', count(*)) from other g join other h on h.a = p.d cross join lateral (select jsonb_build_object('x', p.d) as k) o3 group by o3.k) as j from docs p
