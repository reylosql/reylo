select json_build_object('mine', email = 'a@x.com', 'listed', id in (1, 2), 'in', email in (select nick from people), 'all', email in (select email from people)) as j from people
