use super::*;

const PARENT: &str = "_moq._udp.local.";
const SUBTYPE: &str = "_moqcast._sub._moq._udp.local.";
const OTHER: &str = "_other._sub._moq._udp.local.";
const INSTANCE: &str = "publisher._moq._udp.local.";
const HOST: &str = "publisher.local.";
const IP: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 10);
const INDEX: u32 = 1;

// Feed serialized DNS packets into the normal query and response handlers.
// No multicast sockets, interface enumeration, daemon thread, or timer loop.
fn packet_daemon() -> Zeroconf {
    let intf = MyIntf {
        index: INDEX,
        name: "fixture".to_owned(),
        addrs: HashSet::from([IfAddr::V4(if_addrs::Ifv4Addr {
            ip: IP,
            netmask: Ipv4Addr::new(255, 255, 255, 0),
            broadcast: None,
            prefixlen: 24,
        })]),
        max_packet_size_v4: MAX_PKT_DEFAULT,
        max_packet_size_v6: MAX_PKT_DEFAULT,
    };
    let poller = Poll::new().unwrap();
    let waker = Arc::new(Waker::new(poller.registry(), Token(WAKER_EVENT_KEY)).unwrap());
    Zeroconf {
        port: MDNS_PORT,
        my_intfs: HashMap::from([(INDEX, intf)]),
        ipv4_sock: None,
        ipv6_sock: None,
        my_services: HashMap::new(),
        cache: DnsCache::new(),
        dns_registry_map: HashMap::from([(INDEX, DnsRegistry::new())]),
        service_queriers: HashMap::new(),
        hostname_resolvers: HashMap::new(),
        retransmissions: Vec::new(),
        delayed_responses: Vec::new(),
        counters: HashMap::new(),
        poller,
        monitors: Vec::new(),
        service_name_len_max: SERVICE_NAME_LEN_MAX_DEFAULT,
        ip_check_interval: 0,
        next_ip_check: None,
        max_packet_sizes: Vec::new(),
        if_selections: Vec::new(),
        timers: BinaryHeap::new(),
        ipv4_socket_state: SocketState {
            bind_error: Some("no socket in packet fixture".to_owned()),
        },
        ipv6_socket_state: SocketState {
            bind_error: Some("no socket in packet fixture".to_owned()),
        },
        join_failures: HashMap::new(),
        pending_resolves: HashSet::new(),
        resolved: HashSet::new(),
        multicast_loop_v4: false,
        multicast_loop_v6: false,
        accept_unsolicited: false,
        include_apple_p2p: false,
        cmd_sender: flume::unbounded().0,
        waker,
        test_down_interfaces: HashSet::new(),
    }
}

fn decode(packet: DnsOutgoing, intf: &MyIntf) -> DnsIncoming {
    let mut bytes = packet.to_data_on_wire(MAX_PKT_DEFAULT, true);
    assert_eq!(bytes.len(), 1);
    DnsIncoming::new(bytes.pop().unwrap(), intf.into()).unwrap()
}

fn response(questions: &[&str], known: Option<(&str, &str, u32)>) -> Option<DnsIncoming> {
    let mut publisher = packet_daemon();
    let mut service = ServiceInfo::new(
        SUBTYPE,
        "publisher",
        HOST,
        IpAddr::V4(IP),
        4443,
        &[("app", "desktop")][..],
    )
    .unwrap();
    service.set_status(INDEX, ServiceStatus::Announced);
    publisher.my_services.insert(INSTANCE.to_owned(), service);

    let mut query = DnsOutgoing::new(FLAGS_QR_QUERY);
    for question in questions {
        query.add_question(question, RRType::PTR);
    }
    if let Some((owner, alias, ttl)) = known {
        query.add_answer_record(DnsPointer::new(
            owner,
            RRType::PTR,
            CLASS_IN,
            ttl,
            alias.into(),
        ));
    }
    let query = decode(query, &publisher.my_intfs[&INDEX]);
    publisher.handle_query(
        query,
        INDEX,
        (Ipv4Addr::new(192, 0, 2, 20), MDNS_PORT).into(),
    );

    assert!(publisher.delayed_responses.len() <= 1);
    publisher
        .delayed_responses
        .pop()
        .map(|r| decode(r.out, &publisher.my_intfs[&INDEX]))
}

fn ptr_owners(records: &[DnsRecordBox]) -> Vec<&str> {
    records
        .iter()
        .filter(|rr| rr.get_type() == RRType::PTR)
        .map(|rr| {
            let ptr = rr.any().downcast_ref::<DnsPointer>().unwrap();
            assert_eq!(ptr.alias(), INSTANCE);
            rr.get_name()
        })
        .collect()
}

fn resolves(question: &str, browse: &str) -> Vec<ResolvedService> {
    let mut listener = packet_daemon();
    let (tx, rx) = flume::unbounded();
    listener.service_queriers.insert(browse.to_owned(), tx);
    listener.handle_response(response(&[question], None).unwrap(), INDEX);
    rx.try_iter()
        .filter_map(|event| match event {
            ServiceEvent::ServiceResolved(service) => Some(*service),
            _ => None,
        })
        .collect()
}

#[test]
fn cold_subtype_browse_resolves_from_the_queried_ptr_answer() {
    let found = resolves(SUBTYPE, SUBTYPE);
    assert_eq!(found.len(), 1);
    let service = &found[0];
    assert_eq!(service.get_fullname(), INSTANCE);
    assert_eq!(service.get_hostname(), HOST);
    assert_eq!(service.get_port(), 4443);
    assert_eq!(service.get_property_val_str("app"), Some("desktop"));
    assert_eq!(service.get_addresses_v4(), HashSet::from([IP]));
    assert_eq!(service.get_subtype().as_deref(), Some(SUBTYPE));

    let reply = response(&[SUBTYPE], None).unwrap();
    assert_eq!(ptr_owners(reply.answers()), [SUBTYPE]);
    assert!(!ptr_owners(reply.additionals()).contains(&SUBTYPE));
    assert!(resolves(SUBTYPE, OTHER).is_empty());
    assert!(response(&[OTHER], None).is_none());
}

#[test]
fn parent_browse_preserves_subtype_metadata() {
    let reply = response(&[PARENT], None).unwrap();
    assert_eq!(ptr_owners(reply.answers()), [PARENT]);
    assert_eq!(ptr_owners(reply.additionals()), [SUBTYPE]);
    let found = resolves(PARENT, PARENT);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].get_subtype().as_deref(), Some(SUBTYPE));
    assert!(resolves(PARENT, SUBTYPE).is_empty());
}

#[test]
fn only_the_matching_known_ptr_suppresses_the_answer() {
    let known_subtype = response(&[PARENT], Some((SUBTYPE, INSTANCE, 4500))).unwrap();
    assert_eq!(ptr_owners(known_subtype.answers()), [PARENT]);
    assert!(ptr_owners(known_subtype.additionals()).is_empty());

    for (question, other) in [(PARENT, SUBTYPE), (SUBTYPE, PARENT)] {
        assert!(response(&[question], Some((question, INSTANCE, 4500))).is_none());
        for known in [
            (other, INSTANCE, 4500),
            (question, "other._moq._udp.local.", 4500),
            (question, INSTANCE, 1),
        ] {
            let reply = response(&[question], Some(known)).unwrap();
            assert_eq!(ptr_owners(reply.answers()), [question]);
        }
    }
}

#[test]
fn one_packet_can_query_both_parent_and_subtype() {
    for questions in [[PARENT, SUBTYPE], [SUBTYPE, PARENT]] {
        let reply = response(&questions, None).unwrap();
        assert_eq!(ptr_owners(reply.answers()), questions);
        assert!(ptr_owners(reply.additionals()).is_empty());

        for &known in &questions {
            let reply = response(&questions, Some((known, INSTANCE, 4500))).unwrap();
            let remaining = if known == PARENT { SUBTYPE } else { PARENT };
            assert_eq!(ptr_owners(reply.answers()), [remaining]);
            assert!(ptr_owners(reply.additionals()).is_empty());
        }
    }
}
