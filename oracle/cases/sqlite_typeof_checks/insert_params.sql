insert into jobs (id, parent, run_at, price, done, either) values (:id, :parent, :at, :price, :done, :either) returning id, parent, run_at
