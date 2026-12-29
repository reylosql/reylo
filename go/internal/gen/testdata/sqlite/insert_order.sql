insert into orders (user_id, code, quantity, total, paid, gift, label, ref, placed_on, shipped_at, updated_at, price)
values (:user_id, :code, :quantity, :total, :paid, :gift, :label, cast(:ref as text), cast(:placed_on as text), :shipped_at::nullable(text), :updated_at::nullable(text), :price::nullable(real))
returning id
