select inet6_ntoa(ip) as ip from sessions where ip = inet6_aton(:ip)
