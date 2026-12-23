use super::*;

const PARENT: &str = "_moq._udp.local.";
const SUBTYPE: &str = "_moqcast._sub._moq._udp.local.";
const OTHER: &str = "_other._sub._moq._udp.local.";
const INSTANCE: &str = "publisher._moq._udp.local.";
const HOST: &str = "publisher.local.";
const IP: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 10);
const INDEX: u32 = 1;
const NSEC_SRV_ONLY: &[u8] = &[0, 0, 0, 0, 0x40];
const NSEC_SRV_AND_TXT: &[u8] = &[0, 0, 0x80, 0, 0x40];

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
        resolve_backoff: BTreeMap::new(),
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
    listener.set_service_querier(browse.to_owned(), tx, false);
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

fn browser(ty: &str) -> (Zeroconf, Receiver<ServiceEvent>) {
    let mut listener = packet_daemon();
    let (tx, rx) = flume::unbounded();
    listener.set_service_querier(ty.to_owned(), tx, false);
    (listener, rx)
}

#[test]
fn expired_srv_resolves_again_while_the_subtype_ptr_is_known() {
    let (mut listener, events) = browser(SUBTYPE);
    listener.handle_response(response(&[SUBTYPE], None).unwrap(), INDEX);
    assert!(events
        .try_iter()
        .any(|e| matches!(e, ServiceEvent::ServiceResolved(_))));

    let now = Instant::now() + Duration::from_secs(121);
    listener.expire_services(now);
    assert!(matches!(events.try_recv(), Ok(ServiceEvent::ServiceRemoved(_, id)) if id == INSTANCE));
    assert!(listener.cache.get_srv(INSTANCE).is_none());
    assert_eq!(
        listener
            .cache
            .get_known_answers(SUBTYPE, RRType::PTR, now)
            .len(),
        1
    );
    assert!(!listener.resolved.contains(INSTANCE));
    assert!(listener.pending_resolves.contains(INSTANCE));
    assert!(listener
        .query_unresolved(INSTANCE, Instant::now())
        .is_some());

    listener.cache.evict_expired_addr(now);
    let mut reply = DnsOutgoing::new(FLAGS_QR_RESPONSE | FLAGS_AA);
    reply.add_answer_record(DnsSrv::new(
        INSTANCE,
        CLASS_IN | CLASS_CACHE_FLUSH,
        120,
        0,
        0,
        4443,
        HOST.into(),
    ));
    reply.add_additional_answer(DnsAddress::new(
        HOST,
        RRType::A,
        CLASS_IN | CLASS_CACHE_FLUSH,
        120,
        IpAddr::V4(IP),
        InterfaceId::default(),
    ));
    listener.handle_response(decode(reply, &listener.my_intfs[&INDEX]), INDEX);
    assert!(
        matches!(events.try_recv(), Ok(ServiceEvent::ServiceResolved(info)) if info.port == 4443)
    );
    assert!(!listener.pending_resolves.contains(INSTANCE));
    assert!(listener.resolved.contains(INSTANCE));
}

#[test]
fn shared_srv_expires_for_both_browsers_without_duplicate_resolve() {
    let (mut listener, parent) = browser(PARENT);
    let (tx, subtype) = flume::unbounded();
    listener.set_service_querier(SUBTYPE.to_owned(), tx, false);
    listener.handle_response(response(&[PARENT, SUBTYPE], None).unwrap(), INDEX);
    let now = Instant::now() + Duration::from_secs(121);
    listener.expire_services(now);
    for events in [parent, subtype] {
        assert_eq!(
            events
                .try_iter()
                .filter(|e| matches!(e, ServiceEvent::ServiceRemoved(_, _)))
                .count(),
            1
        );
    }
    assert_eq!(listener.pending_resolves.len(), 1);
    assert_eq!(listener.retransmissions.len(), 1);
}

#[test]
fn expired_ptr_does_not_restart_resolution() {
    let (mut listener, events) = browser(SUBTYPE);
    listener.handle_response(response(&[SUBTYPE], None).unwrap(), INDEX);
    let now = Instant::now() + Duration::from_secs(4501);
    listener.expire_services(now);
    assert_eq!(
        events
            .try_iter()
            .filter(|e| matches!(e, ServiceEvent::ServiceRemoved(_, _)))
            .count(),
        1
    );
    assert!(!listener.pending_resolves.contains(INSTANCE));
    assert!(listener.retransmissions.is_empty());
}

#[test]
fn additional_address_updates_the_resolved_service_without_a_removal() {
    let (mut listener, events) = browser(SUBTYPE);
    listener.handle_response(response(&[SUBTYPE], None).unwrap(), INDEX);
    assert!(events
        .try_iter()
        .any(|e| matches!(e, ServiceEvent::ServiceResolved(_))));
    let extra = Ipv4Addr::new(192, 0, 2, 11);
    let mut reply = DnsOutgoing::new(FLAGS_QR_RESPONSE | FLAGS_AA);
    reply.add_answer_record(DnsAddress::new(
        HOST,
        RRType::A,
        CLASS_IN,
        120,
        IpAddr::V4(extra),
        InterfaceId::default(),
    ));
    listener.handle_response(decode(reply, &listener.my_intfs[&INDEX]), INDEX);
    assert!(
        matches!(events.try_recv(), Ok(ServiceEvent::ServiceResolved(info)) if info.get_addresses_v4() == HashSet::from([IP,extra]))
    );
    assert!(events.try_recv().is_err());
    assert!(!listener.pending_resolves.contains(INSTANCE));
}

#[test]
fn goodbye_cancels_queued_resolution_of_a_missing_srv() {
    let (mut listener, events) = browser(SUBTYPE);
    listener.handle_response(response(&[SUBTYPE], None).unwrap(), INDEX);
    listener.expire_services(Instant::now() + Duration::from_secs(121));
    assert!(listener.pending_resolves.contains(INSTANCE));

    let mut goodbye = DnsOutgoing::new(FLAGS_QR_RESPONSE | FLAGS_AA);
    goodbye.add_answer_record(DnsPointer::new(
        SUBTYPE,
        RRType::PTR,
        CLASS_IN,
        0,
        INSTANCE.into(),
    ));
    listener.handle_response(decode(goodbye, &listener.my_intfs[&INDEX]), INDEX);
    let queued = listener.retransmissions.pop().unwrap();
    listener.exec_command(queued.command, true);
    assert!(!listener.pending_resolves.contains(INSTANCE));
    assert!(listener.retransmissions.is_empty());
    assert_eq!(
        events
            .try_iter()
            .filter(|e| matches!(e, ServiceEvent::ServiceResolved(_)))
            .count(),
        1
    );
}

fn without_txt() -> DnsIncoming {
    let mut reply = response(&[SUBTYPE], None).unwrap();
    reply
        .additionals_mut()
        .retain(|r| r.get_type() != RRType::TXT);
    reply
}

#[test]
fn missing_txt_can_arrive_after_the_address() {
    let (mut listener, events) = browser(SUBTYPE);
    listener.handle_response(without_txt(), INDEX);
    assert!(events
        .try_iter()
        .any(|e| matches!(e, ServiceEvent::ServiceResolved(_))));
    assert!(listener.pending_resolves.contains(INSTANCE));
    assert!(listener
        .query_unresolved(INSTANCE, Instant::now())
        .is_some());

    let mut reply = DnsOutgoing::new(FLAGS_QR_RESPONSE | FLAGS_AA);
    reply.add_answer_record(DnsTxt::new(
        INSTANCE,
        CLASS_IN | CLASS_CACHE_FLUSH,
        4500,
        b"\x0bapp=desktop".to_vec(),
    ));
    listener.handle_response(decode(reply, &listener.my_intfs[&INDEX]), INDEX);
    assert!(
        matches!(events.try_recv(), Ok(ServiceEvent::ServiceResolved(info)) if info.get_property_val_str("app") == Some("desktop"))
    );
    assert!(!listener.pending_resolves.contains(INSTANCE));
    assert!(listener
        .query_unresolved(INSTANCE, Instant::now())
        .is_none());
}

#[test]
fn empty_txt_is_present_and_does_not_trigger_a_query() {
    let (mut listener, _events) = browser(SUBTYPE);
    let mut reply = without_txt();
    reply
        .additionals_mut()
        .push(DnsTxt::new(INSTANCE, CLASS_IN | CLASS_CACHE_FLUSH, 4500, vec![0]).boxed());
    listener.handle_response(reply, INDEX);
    assert!(listener.resolved.contains(INSTANCE));
    assert!(!listener.pending_resolves.contains(INSTANCE));
    assert!(listener
        .query_unresolved(INSTANCE, Instant::now())
        .is_none());
}

#[test]
fn resolve_and_browse_share_the_same_question_deadline() {
    let (mut listener, _events) = browser(SUBTYPE);
    listener.handle_response(without_txt(), INDEX);

    let first = listener.retransmissions.pop().unwrap().next_time;
    let key = (INDEX, INSTANCE.to_owned(), RRType::TXT);
    for (sent, due) in [(0, 1), (1, 3), (3, 7), (7, 15)] {
        let now = first + Duration::from_secs(sent);
        let next = first + Duration::from_secs(due);
        assert_eq!(listener.query_unresolved(INSTANCE, now), Some(next));
        let early = next - Duration::from_millis(1);
        assert_eq!(listener.query_unresolved(INSTANCE, early), Some(next));
        assert_eq!(listener.resolve_backoff[&key].last_sent, now);
    }

    let mut now = first + Duration::from_secs(15);
    for interval in [16, 32, 64, 128, 256, 512, 1024, 2048, 3600, 3600] {
        let next = now + Duration::from_secs(interval);
        assert_eq!(listener.query_unresolved(INSTANCE, now), Some(next));
        now = next;
    }
}

fn nsec_reply(intf: &MyIntf, owner: &str, class: u16, bitmap: Vec<u8>) -> DnsIncoming {
    let mut reply = DnsOutgoing::new(FLAGS_QR_RESPONSE | FLAGS_AA);
    reply.add_answer_record(DnsNSec::new(owner, class, 120, owner.into(), bitmap));
    decode(reply, intf)
}

#[test]
fn negative_txt_is_scoped_to_the_link_and_expires() {
    let mut listener = packet_daemon();
    let mut other = packet_daemon().my_intfs.remove(&INDEX).unwrap();
    other.index = INDEX + 1;
    other.name = "other".into();
    listener.my_intfs.insert(other.index, other);

    let reply = nsec_reply(
        &listener.my_intfs[&INDEX],
        &INSTANCE.to_ascii_uppercase(),
        CLASS_IN | CLASS_CACHE_FLUSH,
        NSEC_SRV_ONLY.to_vec(),
    );
    listener.handle_response(reply, INDEX);
    let now = Instant::now();
    listener.query_unresolved(INSTANCE, now);
    let asked = |idx, ty| {
        listener
            .resolve_backoff
            .contains_key(&(idx, INSTANCE.to_owned(), ty))
    };
    assert!(!asked(INDEX, RRType::TXT));
    assert!(asked(INDEX, RRType::SRV));
    assert!(asked(INDEX + 1, RRType::TXT));
    assert!(asked(INDEX + 1, RRType::SRV));

    let later = now + Duration::from_secs(121);
    listener.expire_services(later);
    assert_eq!(listener.cache.nsec_count(), 0);
    listener.query_unresolved(INSTANCE, later);
    assert_eq!(
        listener.resolve_backoff[&(INDEX, INSTANCE.to_owned(), RRType::TXT)].last_sent,
        later
    );
}

#[test]
fn unrelated_nsec_and_positive_txt_bits_do_not_block_resolution() {
    let mut listener = packet_daemon();
    for (owner, class, bitmap) in [
        (HOST, CLASS_IN, vec![0x40]),
        (INSTANCE, 3, NSEC_SRV_ONLY.to_vec()),
        (INSTANCE, CLASS_IN, vec![0, 0, 0, 0, 0x40, 1]),
        (INSTANCE, CLASS_IN, NSEC_SRV_AND_TXT.to_vec()),
    ] {
        let reply = nsec_reply(&listener.my_intfs[&INDEX], owner, class, bitmap);
        listener.handle_response(reply, INDEX);
        assert!(listener
            .cache
            .negative_until(
                &listener.my_intfs[&INDEX],
                INSTANCE,
                RRType::TXT,
                Instant::now()
            )
            .is_none());
    }
}

#[test]
fn stopping_only_one_browse_keeps_shared_endpoint_and_retry() {
    let (mut listener, _parent) = browser(PARENT);
    let (tx, _subtype) = flume::unbounded();
    listener.set_service_querier(SUBTYPE.to_owned(), tx, false);
    let mut reply = response(&[PARENT, SUBTYPE], None).unwrap();
    reply
        .additionals_mut()
        .retain(|r| r.get_type() != RRType::TXT);
    listener.handle_response(reply, INDEX);
    let queued = listener.retransmissions.pop().unwrap();
    listener.exec_command(queued.command, true);
    listener.exec_command_stop_browse(PARENT.into());
    assert!(listener.cache.get_srv(INSTANCE).is_some());
    assert!(listener.pending_resolves.contains(INSTANCE));
    assert_eq!(listener.resolve_backoff.len(), 1);
    listener.exec_command_stop_browse(SUBTYPE.into());
    assert!(listener.pending_resolves.is_empty());
    assert!(listener.retransmissions.is_empty());
    listener.expire_services(Instant::now() + Duration::from_secs(1));
    assert!(listener.resolve_backoff.is_empty());
}

#[test]
fn cache_only_lookup_does_not_schedule_a_txt_query() {
    let mut listener = packet_daemon();
    listener.accept_unsolicited = true;
    listener.handle_response(without_txt(), INDEX);
    let (tx, events) = flume::unbounded();
    listener.exec_command_browse(false, SUBTYPE.into(), 1, true, tx);
    assert!(events
        .try_iter()
        .any(|e| matches!(e, ServiceEvent::ServiceResolved(_))));
    assert!(listener.retransmissions.is_empty());
}

#[test]
fn expired_srv_does_not_wait_for_the_txt_negative_ttl() {
    let (mut listener, _events) = browser(SUBTYPE);
    let mut reply = without_txt();
    reply.additionals_mut().push(
        DnsNSec::new(
            INSTANCE,
            CLASS_IN | CLASS_CACHE_FLUSH,
            4500,
            INSTANCE.into(),
            NSEC_SRV_ONLY.to_vec(),
        )
        .boxed(),
    );
    listener.handle_response(reply, INDEX);
    let queued = listener.retransmissions.pop().unwrap();
    listener.exec_command(queued.command, true);
    let now = Instant::now();
    assert!(listener.retransmissions[0].next_time > now + Duration::from_secs(4400));
    assert!(listener.resolve_backoff.is_empty());

    listener.expire_services(now + Duration::from_secs(121));
    assert_eq!(listener.retransmissions.len(), 1);
    assert!(listener.retransmissions[0].next_time < Instant::now() + Duration::from_secs(1));
    let queued = listener.retransmissions.pop().unwrap();
    listener.exec_command(queued.command, true);
    assert_eq!(listener.resolve_backoff.len(), 1);
    assert!(listener
        .resolve_backoff
        .contains_key(&(INDEX, INSTANCE.to_owned(), RRType::SRV)));
}

fn send_nsec(listener: &mut Zeroconf, ttl: u32, bitmap: &[u8]) {
    let mut reply = DnsOutgoing::new(FLAGS_QR_RESPONSE | FLAGS_AA);
    reply.add_answer_record(DnsNSec::new(
        INSTANCE,
        CLASS_IN | CLASS_CACHE_FLUSH,
        ttl,
        INSTANCE.into(),
        bitmap.to_vec(),
    ));
    listener.handle_response(decode(reply, &listener.my_intfs[&INDEX]), INDEX);
}

#[test]
fn positive_txt_supersedes_only_its_own_negative_answer() {
    let (mut listener, _events) = browser(SUBTYPE);
    listener.handle_response(without_txt(), INDEX);
    send_nsec(&mut listener, 4500, NSEC_SRV_ONLY);

    let mut reply = DnsOutgoing::new(FLAGS_QR_RESPONSE | FLAGS_AA);
    reply.add_answer_record(DnsTxt::new(
        INSTANCE,
        CLASS_IN | CLASS_CACHE_FLUSH,
        60,
        vec![0],
    ));
    listener.handle_response(decode(reply, &listener.my_intfs[&INDEX]), INDEX);
    assert!(!listener.needs_txt(INSTANCE));
    let later = Instant::now() + Duration::from_secs(61);
    listener.expire_services(later);
    assert!(listener.needs_txt(INSTANCE));
    let intf = &listener.my_intfs[&INDEX];
    assert!(listener
        .cache
        .negative_until(intf, INSTANCE, RRType::TXT, later)
        .is_none());
    assert!(listener
        .cache
        .negative_until(intf, INSTANCE, RRType::AAAA, later)
        .is_some());

    send_nsec(&mut listener, 4500, NSEC_SRV_ONLY);
    let intf = &listener.my_intfs[&INDEX];
    assert!(listener
        .cache
        .negative_until(intf, INSTANCE, RRType::TXT, later)
        .is_some());
}

#[test]
fn shortened_or_replaced_nsec_advances_the_pending_query() {
    for (ttl, bitmap) in [
        (0, NSEC_SRV_ONLY),
        (2, NSEC_SRV_ONLY),
        (120, NSEC_SRV_AND_TXT),
    ] {
        let (mut listener, _events) = browser(SUBTYPE);
        listener.handle_response(without_txt(), INDEX);
        send_nsec(&mut listener, 120, NSEC_SRV_ONLY);
        let queued = listener.retransmissions.pop().unwrap();
        listener.exec_command(queued.command, true);
        assert!(listener.retransmissions[0].next_time > Instant::now() + Duration::from_secs(110));

        send_nsec(&mut listener, ttl, bitmap);
        let later = Instant::now() + Duration::from_secs(3);
        assert_eq!(listener.retransmissions.len(), 1);
        assert!(listener.retransmissions[0].next_time <= later);
        assert_eq!(
            listener.query_unresolved(INSTANCE, later),
            Some(later + Duration::from_secs(1))
        );
    }
}

#[test]
fn negative_reply_ends_the_unanswered_query_series() {
    let (mut listener, _events) = browser(SUBTYPE);
    listener.handle_response(without_txt(), INDEX);
    let first = Instant::now();
    listener.query_unresolved(INSTANCE, first);
    send_nsec(&mut listener, 120, NSEC_SRV_ONLY);
    let until = listener
        .query_unresolved(INSTANCE, first + Duration::from_secs(1))
        .unwrap();
    assert!(until >= first + Duration::from_secs(120));
    assert_eq!(
        listener.query_unresolved(INSTANCE, until),
        Some(until + Duration::from_secs(1))
    );
    assert_eq!(
        listener.query_unresolved(INSTANCE, until + Duration::from_secs(1)),
        Some(until + Duration::from_secs(3))
    );
}

#[test]
fn a_resolved_endpoint_ends_retries_on_other_links_and_address_families() {
    for missing in [RRType::SRV, RRType::A] {
        let (mut listener, _events) = browser(SUBTYPE);
        let mut other = packet_daemon().my_intfs.remove(&INDEX).unwrap();
        other.index += 1;
        listener.my_intfs.insert(other.index, other);

        let mut partial = response(&[SUBTYPE], None).unwrap();
        partial
            .additionals_mut()
            .retain(|r| r.get_type() != missing);
        listener.handle_response(partial, INDEX);
        let first = Instant::now();
        listener.query_unresolved(INSTANCE, first);
        listener.handle_response(response(&[SUBTYPE], None).unwrap(), INDEX);
        let later = first + Duration::from_secs(1800);
        if missing == RRType::SRV {
            listener.expire_services(later);
        } else {
            listener.cache.evict_expired_addr(later);
        }
        listener.query_unresolved(INSTANCE, later);
        let (name, ty) = if missing == RRType::SRV {
            (INSTANCE, RRType::SRV)
        } else {
            (HOST, RRType::AAAA)
        };
        for idx in [INDEX, INDEX + 1] {
            assert_eq!(
                listener.resolve_backoff[&(idx, name.into(), ty)].next(),
                later + Duration::from_secs(1)
            );
        }
    }
}

#[test]
fn cache_only_browse_stays_passive_after_an_announcement_or_expiry() {
    let mut listener = packet_daemon();
    let (tx, events) = flume::unbounded();
    listener.exec_command_browse(false, SUBTYPE.into(), 1, true, tx);
    listener.handle_response(without_txt(), INDEX);
    assert!(events
        .try_iter()
        .any(|e| matches!(e, ServiceEvent::ServiceResolved(_))));
    assert!(listener.retransmissions.is_empty());
    listener.expire_services(Instant::now() + Duration::from_secs(121));
    assert!(listener.pending_resolves.is_empty());
    assert!(listener.retransmissions.is_empty());
}

#[test]
fn passive_subtype_does_not_keep_parent_queries_alive() {
    let (mut listener, _parent) = browser(PARENT);
    let (tx, _subtype) = flume::unbounded();
    listener.exec_command_browse(false, SUBTYPE.into(), 1, true, tx);
    let mut reply = response(&[PARENT, SUBTYPE], None).unwrap();
    reply
        .additionals_mut()
        .retain(|r| r.get_type() != RRType::TXT);
    listener.handle_response(reply, INDEX);
    assert!(listener.pending_resolves.contains(INSTANCE));
    listener.exec_command_stop_browse(PARENT.into());
    assert!(listener.cache.get_srv(INSTANCE).is_some());
    assert!(listener.pending_resolves.is_empty());
    assert!(listener.retransmissions.is_empty());
}

#[test]
fn restarting_a_browse_preserves_the_minimum_query_interval() {
    let (mut listener, _events) = browser(SUBTYPE);
    listener.handle_response(without_txt(), INDEX);
    let first = Instant::now();
    listener.query_unresolved(INSTANCE, first);
    listener.exec_command_stop_browse(SUBTYPE.into());
    let (tx, _rx) = flume::unbounded();
    listener.exec_command_browse(false, SUBTYPE.into(), 1, false, tx);
    listener.handle_response(without_txt(), INDEX);
    let earliest = first + Duration::from_secs(1);
    assert_eq!(
        listener.query_unresolved(INSTANCE, first + Duration::from_millis(300)),
        Some(earliest)
    );
    assert_eq!(
        listener.query_unresolved(INSTANCE, earliest),
        Some(earliest + Duration::from_secs(1))
    );
}

#[test]
fn removing_the_last_address_triggers_address_lookup() {
    let (mut listener, _events) = browser(SUBTYPE);
    listener.handle_response(response(&[SUBTYPE], None).unwrap(), INDEX);
    listener
        .cache
        .remove_addrs_on_disabled_intf(INDEX, IpType::V6);
    assert!(listener.missing_questions(INSTANCE).1.is_empty());
    let intf = &listener.my_intfs[&INDEX];
    let addr = intf.addrs.iter().next().unwrap().clone();
    let disabled = tests::test_interface(&intf.name, INDEX, addr);
    listener.del_interface_addr(&disabled);
    assert!(!listener.resolved.contains(INSTANCE));
    assert!(listener.pending_resolves.contains(INSTANCE));
    assert_eq!(
        listener.missing_questions(INSTANCE).1,
        &[RRType::A, RRType::AAAA]
    );
}

#[test]
fn disabling_one_link_keeps_an_address_on_another_link() {
    let (mut listener, events) = browser(SUBTYPE);
    listener.handle_response(response(&[SUBTYPE], None).unwrap(), INDEX);
    let mut other = packet_daemon().my_intfs.remove(&INDEX).unwrap();
    other.index += 1;
    other.name = "other".into();
    let ip = Ipv4Addr::new(192, 0, 2, 11);
    let mut reply = DnsOutgoing::new(FLAGS_QR_RESPONSE | FLAGS_AA);
    reply.add_answer_record(DnsAddress::new(
        HOST,
        RRType::A,
        CLASS_IN,
        120,
        IpAddr::V4(ip),
        InterfaceId::default(),
    ));
    let reply = decode(reply, &other);
    listener.my_intfs.insert(other.index, other);
    listener.handle_response(reply, INDEX + 1);
    assert_eq!(events.try_iter().count(), 3);

    let intf = &listener.my_intfs[&INDEX];
    let addr = intf.addrs.iter().next().unwrap().clone();
    let disabled = tests::test_interface(&intf.name, INDEX, addr);
    listener.del_interface_addr(&disabled);
    let event = events.try_recv().unwrap();
    assert!(
        matches!(event, ServiceEvent::ServiceResolved(info) if info.get_addresses_v4() == HashSet::from([ip]))
    );
    assert!(events.try_recv().is_err());
    assert!(!listener.pending_resolves.contains(INSTANCE));
}

#[test]
fn replacing_a_browse_with_a_cache_lookup_cancels_its_queries() {
    let (mut listener, _events) = browser(SUBTYPE);
    listener.handle_response(without_txt(), INDEX);
    assert!(listener.pending_resolves.contains(INSTANCE));

    let (tx, _passive) = flume::unbounded();
    listener.exec_command_browse(false, SUBTYPE.into(), 1, true, tx);
    assert!(listener.pending_resolves.is_empty());
    assert!(listener.retransmissions.is_empty());

    let (tx, _active) = flume::unbounded();
    listener.exec_command_browse(false, SUBTYPE.into(), 1, false, tx);
    assert!(listener.pending_resolves.contains(INSTANCE));
}

#[test]
fn nsec_goodbye_matches_even_if_the_cache_flush_bit_changes() {
    let (mut listener, _events) = browser(SUBTYPE);
    listener.handle_response(without_txt(), INDEX);
    send_nsec(&mut listener, 120, NSEC_SRV_ONLY);
    let mut goodbye = DnsOutgoing::new(FLAGS_QR_RESPONSE | FLAGS_AA);
    goodbye.add_answer_record(DnsNSec::new(
        INSTANCE,
        CLASS_IN,
        0,
        INSTANCE.into(),
        NSEC_SRV_ONLY.to_vec(),
    ));
    listener.handle_response(decode(goodbye, &listener.my_intfs[&INDEX]), INDEX);
    let intf = &listener.my_intfs[&INDEX];
    let now = Instant::now();
    assert!(listener
        .cache
        .negative_until(intf, INSTANCE, RRType::TXT, now)
        .is_some());
    let later = now + Duration::from_secs(2);
    assert!(listener
        .cache
        .negative_until(intf, INSTANCE, RRType::TXT, later)
        .is_none());
    assert_eq!(
        listener.query_unresolved(INSTANCE, later),
        Some(later + Duration::from_secs(1))
    );
}

fn announcement(host: &str, port: u16, ttl: u32) -> DnsOutgoing {
    let unique = CLASS_IN | CLASS_CACHE_FLUSH;
    let mut reply = DnsOutgoing::new(FLAGS_QR_RESPONSE | FLAGS_AA);
    reply.add_answer_record(DnsPointer::new(
        SUBTYPE,
        RRType::PTR,
        CLASS_IN,
        ttl,
        INSTANCE.to_string(),
    ));
    reply.add_answer_record(DnsSrv::new(
        INSTANCE,
        unique,
        ttl,
        0,
        0,
        port,
        host.to_string(),
    ));
    reply.add_answer_record(DnsTxt::new(INSTANCE, unique, ttl, vec![0]));
    reply.add_answer_record(DnsAddress::new(
        host,
        RRType::A,
        unique,
        ttl,
        IpAddr::V4(IP),
        InterfaceId::default(),
    ));
    reply
}

fn announce_on(listener: &mut Zeroconf, index: u32, port: u16, ttl: u32) {
    let reply = announcement(HOST, port, ttl);
    listener.handle_response(decode(reply, &listener.my_intfs[&index]), index);
}

#[test]
fn goodbye_on_one_interface_keeps_the_subtype_on_the_other() {
    for second_port in [80, 81] {
        let (mut listener, events) = browser(SUBTYPE);
        let mut other = packet_daemon().my_intfs.remove(&INDEX).unwrap();
        other.index = INDEX + 1;
        other.name = "other".into();
        listener.my_intfs.insert(other.index, other);

        announce_on(&mut listener, INDEX, 80, 120);
        assert!(matches!(
            events.try_recv(),
            Ok(ServiceEvent::ServiceFound(..))
        ));
        assert!(
            matches!(events.try_recv(), Ok(ServiceEvent::ServiceResolved(info)) if info.port == 80)
        );
        listener.cache.age_records(Duration::from_secs(2));
        announce_on(&mut listener, INDEX + 1, second_port, 120);
        assert!(
            matches!(events.try_recv(), Ok(ServiceEvent::ServiceResolved(info)) if info.port == second_port)
        );
        assert!(events.try_recv().is_err());

        listener.cache.age_records(Duration::from_secs(2));
        listener.expire_services(Instant::now());
        assert!(events.try_recv().is_err());

        announce_on(&mut listener, INDEX + 1, second_port, 0);
        listener.cache.age_records(Duration::from_secs(2));
        listener.expire_services(Instant::now());
        if second_port != 80 {
            assert!(
                matches!(events.try_recv(), Ok(ServiceEvent::ServiceResolved(info)) if info.port == 80)
            );
        }
        assert!(events.try_recv().is_err());
        assert!(listener.pending_resolves.is_empty());

        announce_on(&mut listener, INDEX, 80, 0);
        listener.cache.age_records(Duration::from_secs(2));
        listener.expire_services(Instant::now());
        assert!(
            matches!(events.try_recv(), Ok(ServiceEvent::ServiceRemoved(ty, name)) if ty == SUBTYPE && name == INSTANCE)
        );
        assert!(events.try_recv().is_err());
        assert!(listener.pending_resolves.is_empty());
    }
}

#[test]
fn a_missing_address_on_the_other_link_does_not_block_txt_lookup() {
    let (mut listener, _events) = browser(SUBTYPE);
    let mut other = packet_daemon().my_intfs.remove(&INDEX).unwrap();
    other.index += 1;
    other.name = "other".into();
    listener.my_intfs.insert(other.index, other);

    let active = "active.local.";
    for (index, host) in [(INDEX, HOST), (INDEX + 1, active)] {
        let mut reply = decode(announcement(host, 80, 120), &listener.my_intfs[&index]);
        reply.answers_mut().retain(|r| r.get_type() != RRType::TXT);
        listener.handle_response(reply, index);
    }
    listener
        .cache
        .remove_addrs_on_disabled_intf(INDEX, IpType::V4);
    let service = listener
        .resolve_service_from_cache(SUBTYPE, INSTANCE)
        .unwrap();
    assert!(service.is_valid());
    assert_eq!(service.host, active);
    assert!(listener.pending_resolves.contains(INSTANCE));
    assert_eq!(
        listener.missing_questions(INSTANCE),
        (INSTANCE, &[RRType::TXT][..])
    );

    // After the active host withdraws, the other address really is needed.
    let goodbye = decode(
        announcement(active, 80, 0),
        &listener.my_intfs[&(INDEX + 1)],
    );
    listener.handle_response(goodbye, INDEX + 1);
    assert_eq!(
        listener.missing_questions(INSTANCE),
        (HOST, &[RRType::A, RRType::AAAA][..])
    );
}
