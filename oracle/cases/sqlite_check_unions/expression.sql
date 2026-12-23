select upper(status) as shout, status || '' as same, coalesce(tier, 'none') as tier from orders
