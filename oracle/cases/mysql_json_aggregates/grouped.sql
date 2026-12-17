select json_object('total', sum(qty), 'mean', avg(qty), 'low', min(at), 'high', max(ratio), 'paid', sum(amt), 'n', count(*)) as o from sales group by store
