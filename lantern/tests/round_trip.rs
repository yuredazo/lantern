#![cfg(windows)]

use std::time::{Duration, Instant};

use lantern::{Error, Receiver, Sender};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_FLAG, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_QUEUE_DESC, D3D12_DESCRIPTOR_HEAP_DESC,
    D3D12_DESCRIPTOR_HEAP_TYPE_RTV, D3D12_FENCE_FLAG_NONE, D3D12CreateDevice,
    ID3D12CommandAllocator, ID3D12CommandList, ID3D12CommandQueue, ID3D12DescriptorHeap,
    ID3D12Device, ID3D12Fence, ID3D12GraphicsCommandList, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::Interface;

const WAIT: Duration = Duration::from_secs(2);

struct Gpu12 {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
}

impl Gpu12 {
    fn new() -> Gpu12 {
        let mut device: Option<ID3D12Device> = None;
        unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut device) }.unwrap();
        let device = device.unwrap();
        let queue = unsafe {
            device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })
        }
        .unwrap();
        Gpu12 { device, queue }
    }

    fn clear(&self, texture: &ID3D12Resource, color: [f32; 4]) {
        unsafe {
            let heap: ID3D12DescriptorHeap = self
                .device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: 1,
                    ..Default::default()
                })
                .unwrap();
            let target = heap.GetCPUDescriptorHandleForHeapStart();
            self.device.CreateRenderTargetView(texture, None, target);
            let allocator: ID3D12CommandAllocator = self
                .device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                .unwrap();
            let list: ID3D12GraphicsCommandList = self
                .device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
                .unwrap();
            list.ClearRenderTargetView(target, &color, None);
            list.Close().unwrap();
            self.queue
                .ExecuteCommandLists(&[Some(list.cast::<ID3D12CommandList>().unwrap())]);
        }
    }
}

fn gpu11() -> (ID3D11Device, ID3D11DeviceContext) {
    gpu11_on(D3D_DRIVER_TYPE_HARDWARE)
}

fn gpu11_on(driver: D3D_DRIVER_TYPE) -> (ID3D11Device, ID3D11DeviceContext) {
    let mut device = None;
    let mut context = None;
    unsafe {
        D3D11CreateDevice(
            None,
            driver,
            Default::default(),
            D3D11_CREATE_DEVICE_FLAG(0),
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
    }
    .unwrap();
    (device.unwrap(), context.unwrap())
}

fn send(gpu: &Gpu12, sender: &mut Sender, color: [f32; 4]) {
    let deadline = Instant::now() + WAIT;
    let slot = loop {
        if let Some(slot) = sender.next_slot() {
            break slot;
        }
        assert!(
            Instant::now() < deadline,
            "the last frame was never published"
        );
        std::thread::sleep(Duration::from_millis(1));
    };
    gpu.clear(sender.textures().nth(slot).unwrap(), color);
    sender.sent().unwrap();
}

fn receive(
    receiver: &mut Receiver,
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
) -> (u32, u32, [u8; 4]) {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(frame) = receiver.frame().unwrap() {
            let (width, height) = (frame.width, frame.height);
            let staging = staging(device, width, height);
            unsafe {
                context.CopyResource(&staging, frame.texture);
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                context
                    .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .unwrap();
                let pixel = *mapped.pData.cast::<[u8; 4]>();
                context.Unmap(&staging, 0);
                return (width, height, pixel);
            }
        }
        assert!(Instant::now() < deadline, "no frame arrived");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn staging(device: &ID3D11Device, width: u32, height: u32) -> ID3D11Texture2D {
    let mut texture = None;
    unsafe {
        device.CreateTexture2D(
            &D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: lantern::FORMAT,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..Default::default()
            },
            None,
            Some(&mut texture),
        )
    }
    .unwrap();
    texture.unwrap()
}

#[test]
fn a_frame_crosses_from_direct3d_12_to_11_with_its_alpha() {
    let gpu = Gpu12::new();
    let mut sender = Sender::new("Lantern test round trip", &gpu.device, &gpu.queue).unwrap();
    assert!(sender.resize(64, 32).unwrap());
    assert!(!sender.resize(64, 32).unwrap());
    let (device, context) = gpu11();
    let mut receiver = Receiver::open("Lantern test round trip", &device).unwrap();
    assert!(receiver.frame().unwrap().is_none());

    send(
        &gpu,
        &mut sender,
        [128. / 255., 64. / 255., 0., 128. / 255.],
    );
    assert_eq!(
        receive(&mut receiver, &device, &context),
        (64, 32, [128, 64, 0, 128])
    );
    assert!(receiver.frame().unwrap().is_none());

    send(&gpu, &mut sender, [0., 0., 1., 1.]);
    assert_eq!(
        receive(&mut receiver, &device, &context),
        (64, 32, [0, 0, 255, 255])
    );

    assert!(sender.resize(20, 10).unwrap());
    send(&gpu, &mut sender, [0., 0., 0., 0.]);
    assert_eq!(
        receive(&mut receiver, &device, &context),
        (20, 10, [0, 0, 0, 0])
    );

    drop(sender);
    assert!(matches!(receiver.frame(), Err(Error::NotFound)));
}

#[test]
fn the_sender_writes_ahead_while_earlier_frames_are_on_the_gpu() {
    let gpu = Gpu12::new();
    let mut sender = Sender::new("Lantern test write ahead", &gpu.device, &gpu.queue).unwrap();
    sender.resize(8, 8).unwrap();
    let gate: ID3D12Fence = unsafe { gpu.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.unwrap();
    unsafe { gpu.queue.Wait(&gate, 1) }.unwrap();

    let mut written = Vec::new();
    for _ in 0..3 {
        let slot = sender
            .next_slot()
            .expect("a free slot while earlier frames wait on the GPU");
        gpu.clear(sender.textures().nth(slot).unwrap(), [0., 0., 0., 1.]);
        sender.sent().unwrap();
        written.push(slot);
    }
    written.sort_unstable();
    assert_eq!(written, [0, 1, 2]);
    assert_eq!(sender.next_slot(), None);

    unsafe { gate.Signal(1) }.unwrap();
    let deadline = Instant::now() + WAIT;
    while sender.next_slot().is_none() {
        assert!(Instant::now() < deadline, "the slot never came free");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn the_frame_before_one_still_on_the_gpu_is_shown() {
    let gpu = Gpu12::new();
    let mut sender = Sender::new("Lantern test late frame", &gpu.device, &gpu.queue).unwrap();
    sender.resize(8, 8).unwrap();
    let (device, context) = gpu11();
    let mut receiver = Receiver::open("Lantern test late frame", &device).unwrap();
    send(&gpu, &mut sender, [0., 1., 0., 1.]);
    assert_eq!(
        receive(&mut receiver, &device, &context),
        (8, 8, [0, 255, 0, 255])
    );

    send(&gpu, &mut sender, [1., 0., 0., 1.]);
    let done: ID3D12Fence = unsafe { gpu.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.unwrap();
    unsafe { gpu.queue.Signal(&done, 1) }.unwrap();
    let deadline = Instant::now() + WAIT;
    while unsafe { done.GetCompletedValue() } < 1 {
        assert!(Instant::now() < deadline, "the red frame never finished");
        std::thread::sleep(Duration::from_millis(1));
    }
    let gate: ID3D12Fence = unsafe { gpu.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.unwrap();
    unsafe { gpu.queue.Wait(&gate, 1) }.unwrap();
    send(&gpu, &mut sender, [0., 0., 1., 1.]);

    assert_eq!(
        receive(&mut receiver, &device, &context),
        (8, 8, [255, 0, 0, 255])
    );
    assert!(receiver.frame().unwrap().is_none());
    assert_eq!(receiver.late(), 1);

    unsafe { gate.Signal(1) }.unwrap();
    assert_eq!(
        receive(&mut receiver, &device, &context),
        (8, 8, [0, 0, 255, 255])
    );
}

#[test]
fn a_missing_or_badly_named_sender_is_refused() {
    let (device, _) = gpu11();
    assert!(matches!(
        Receiver::open("Lantern test nobody", &device),
        Err(Error::NotFound)
    ));
    assert!(matches!(
        Receiver::open("Global\\Lantern.x", &device),
        Err(Error::Name)
    ));
}

#[test]
fn a_frame_too_large_is_refused() {
    let gpu = Gpu12::new();
    let mut sender = Sender::new("Lantern test large", &gpu.device, &gpu.queue).unwrap();
    assert!(matches!(sender.resize(16385, 16), Err(Error::Format(_))));
    assert!(matches!(sender.resize(0, 16), Err(Error::Format(_))));
}

#[test]
fn a_running_sender_keeps_its_name_and_is_listed() {
    let gpu = Gpu12::new();
    let first = Sender::new("Lantern test taken", &gpu.device, &gpu.queue).unwrap();
    assert!(
        lantern::senders()
            .unwrap()
            .contains(&"Lantern test taken".to_string())
    );
    assert!(matches!(
        Sender::new("Lantern test taken", &gpu.device, &gpu.queue),
        Err(Error::Taken)
    ));
    drop(first);
    assert!(
        !lantern::senders()
            .unwrap()
            .contains(&"Lantern test taken".to_string())
    );
    let again = Sender::new("Lantern test taken", &gpu.device, &gpu.queue);
    assert!(again.is_ok());
}

#[test]
fn a_receiver_on_another_gpu_is_told_so() {
    let gpu = Gpu12::new();
    let _sender = Sender::new("Lantern test other gpu", &gpu.device, &gpu.queue).unwrap();
    let (software, _) = gpu11_on(D3D_DRIVER_TYPE_WARP);
    assert!(matches!(
        Receiver::open("Lantern test other gpu", &software),
        Err(Error::OtherGpu)
    ));
}
