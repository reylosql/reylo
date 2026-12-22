update jobs set owner = :owner where kind = 'owned' returning owner
