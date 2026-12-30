select row(short, fixed, amount, bits, dims)::text as kept from codes where id = :id
