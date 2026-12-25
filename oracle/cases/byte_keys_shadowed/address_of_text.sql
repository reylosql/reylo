select hash from tokens where ip = host(:ip::inet)::inet
